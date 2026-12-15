#![doc = include_str!("../../docs/rustdoc/engine/selection.md")]

use crate::{Error, FetchOptions, Result};
use globset::{Glob, GlobBuilder, GlobSet, GlobSetBuilder};
use simple_fs::SPath;
use std::collections::BTreeSet;
use std::path::Path;

/// A validated, portable file path relative to the requested content root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ContentPath(SPath);

/// Filters compiled once for both discovered and previously managed paths.
pub(crate) struct Selection {
	include: Option<GlobSet>,
	exclude: GlobSet,
}

/// Constructors
impl ContentPath {
	/// Accepts slash-separated source text after any source-specific decoding.
	/// Backslashes are rejected, never remapped to separators.
	pub(crate) fn from_slash_path(raw: &str) -> Result<Self> {
		if !raw.split('/').all(is_portable_component) {
			return Err(Error::InvalidConfiguration("invalid relative content path".into()));
		}

		let path = SPath::from(raw);
		if path.as_str() != raw {
			return Err(Error::InvalidConfiguration(
				"relative content path changed during normalization".into(),
			));
		}
		Ok(Self(path))
	}

	/// Accepts a decoded single-resource filename without allowing separators.
	pub(crate) fn from_filename(raw: &str) -> Result<Self> {
		if raw.contains('/') {
			return Err(Error::InvalidConfiguration(
				"content filename contains a separator".into(),
			));
		}
		Self::from_slash_path(raw)
	}

	/// Validates native path text before converting it to an `SPath`.
	pub(crate) fn from_native(path: &Path) -> Result<Self> {
		let raw = path
			.to_str()
			.ok_or_else(|| Error::InvalidConfiguration("relative content path is not valid UTF-8".into()))?;
		#[cfg(windows)]
		let normalized = raw.replace('\\', "/");
		#[cfg(windows)]
		let raw = normalized.as_str();

		Self::from_slash_path(raw)
	}
}

/// Accessors
impl ContentPath {
	pub(crate) fn as_path(&self) -> &SPath {
		&self.0
	}

	pub(crate) fn html_stem(&self) -> Option<&str> {
		let (stem, extension) = self.0.as_str().rsplit_once('.')?;
		(!stem.is_empty()
			&& !stem.ends_with('/')
			&& (extension.eq_ignore_ascii_case("html") || extension.eq_ignore_ascii_case("htm")))
		.then_some(stem)
	}
}

/// Compilation
impl Selection {
	pub(crate) fn compile(options: &FetchOptions) -> Result<Self> {
		let mut include = GlobSetBuilder::new();
		let mut exclude = GlobSetBuilder::new();
		let mut has_positive = false;

		for pattern in options.include.iter().flatten() {
			if let Some(negative) = pattern.strip_prefix('!') {
				exclude.add(compile_glob(negative)?);
			} else {
				include.add(compile_glob(pattern)?);
				has_positive = true;
			}
		}
		for pattern in options.exclude.iter().flatten() {
			exclude.add(compile_glob(pattern)?);
		}

		Ok(Self {
			include: has_positive.then(|| build_glob_set(&include)).transpose()?,
			exclude: build_glob_set(&exclude)?,
		})
	}
}

/// Selection
impl Selection {
	pub(crate) fn matches(&self, path: &ContentPath) -> bool {
		let path = path.as_path().as_str();
		self.include.as_ref().is_none_or(|include| include.is_match(path)) && !self.exclude.is_match(path)
	}

	/// Rejects incomplete discovery and checks the full listing for collisions before filtering.
	pub(crate) fn select_discovered<T>(
		&self,
		discovery: Result<Vec<(ContentPath, T)>>,
	) -> Result<Vec<(ContentPath, T)>> {
		let mut discovered = discovery?;
		check_path_collisions(discovered.iter().map(|(path, _)| path))?;
		discovered.retain(|(path, _)| self.matches(path));
		discovered.sort_unstable_by(|(left, _), (right, _)| left.as_path().as_str().cmp(right.as_path().as_str()));
		Ok(discovered)
	}
}

/// Checks source-level collisions. Filesystem equivalence is checked at the destination.
pub(crate) fn check_path_collisions<'a>(paths: impl IntoIterator<Item = &'a ContentPath>) -> Result<()> {
	let mut names = BTreeSet::new();
	for path in paths {
		if !names.insert(path.as_path().as_str()) {
			return Err(Error::PathCollision(path.as_path().clone()));
		}
	}

	for name in &names {
		for (index, _) in name.match_indices('/') {
			let ancestor = &name[..index];
			if names.contains(ancestor) {
				return Err(Error::PathCollision(SPath::from(ancestor)));
			}
		}
	}
	Ok(())
}

// region:    --- Support

fn is_portable_component(component: &str) -> bool {
	if component.is_empty()
		|| component.ends_with(['.', ' '])
		|| component
			.chars()
			.any(|ch| ch.is_control() || matches!(ch, '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*'))
	{
		return false;
	}

	// Windows reserves these device stems even when followed by an extension.
	let stem = component.split_once('.').map_or(component, |(stem, _)| stem);
	let stem = stem.trim_end_matches(' ').to_ascii_uppercase();
	!matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
		&& !matches!(
			stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT")),
			Some("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")
		)
}

fn compile_glob(pattern: &str) -> Result<Glob> {
	// Keep the filter grammar portable: only `*` and whole-segment `**` are wildcards.
	if pattern.contains(['\\', ':', '?', '[', ']', '{', '}'])
		|| pattern.chars().any(char::is_control)
		|| pattern.split('/').any(|segment| {
			segment.is_empty() || matches!(segment, "." | "..") || (segment != "**" && segment.contains("**"))
		}) {
		return Err(Error::InvalidPattern(
			"expected a relative glob with segment-local * or whole-segment **".into(),
		));
	}

	GlobBuilder::new(pattern)
		.literal_separator(true)
		.backslash_escape(false)
		.build()
		.map_err(|_| Error::InvalidPattern("could not compile selection glob".into()))
}

fn build_glob_set(builder: &GlobSetBuilder) -> Result<GlobSet> {
	builder
		.build()
		.map_err(|_| Error::InvalidPattern("could not compile selection glob set".into()))
}

// endregion: --- Support

// region:    --- Tests

#[cfg(test)]
#[path = "selection-tests.rs"]
mod tests;

// endregion: --- Tests
