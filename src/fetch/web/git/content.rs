#![doc = include_str!("../../../../docs/rustdoc/fetch/web/git/content.md")]

use super::command::GitWorkspace;
use super::source::{ResolvedGit, is_oid};
use crate::engine::{ContentPath, Destination, Discovery, FetchTarget, Operation, RetrievalMetadata, SourceFile};
use crate::{Error, ResourceKind, Result};
use simple_fs::SPath;
use std::fs::File;
use std::sync::Arc;
use unicode_normalization::UnicodeNormalization;

/// A regular blob pinned by object ID in the operation's shallow object database.
pub(crate) struct GitBlob {
	workspace: Arc<GitWorkspace>,
	oid: String,
	size: u64,
}

pub(crate) fn target(operation: &Operation, dest_dir: &SPath, git: &ResolvedGit) -> Result<FetchTarget> {
	operation.check_deadline()?;
	let destination = Destination::acquire(dest_dir, &operation.options, None)?;
	let mut source = git.repository.as_str().to_owned();
	if let Some(root) = &git.root {
		source.push('#');
		source.push_str(root.as_path().as_str());
	}
	Ok(FetchTarget {
		destination,
		binding: git.binding.clone(),
		source,
		kind: git.kind,
	})
}

pub(crate) fn discover(operation: &Operation, git: ResolvedGit) -> Result<Discovery<GitBlob>> {
	operation.check_deadline()?;
	let ResolvedGit {
		workspace,
		root,
		kind,
		retrieval,
		..
	} = git;
	let RetrievalMetadata::Git { commit, .. } = &retrieval else {
		return Err(Error::GitRetrievalFailed);
	};
	let root = root.as_ref().map(|root| root.as_path().as_str());
	let listing = match (kind, root) {
		(ResourceKind::GitRepo | ResourceKind::GitTree, None) => {
			workspace.output(&["ls-tree", "-r", "-l", "-z", "--full-tree", commit])?
		}
		(ResourceKind::GitTree, Some(root)) => {
			let tree = format!("{commit}:{root}");
			workspace.output(&["ls-tree", "-r", "-l", "-z", "--full-tree", &tree])?
		}
		(ResourceKind::GitFile, Some(root)) => {
			workspace.output(&["--literal-pathspecs", "ls-tree", "-l", "-z", "--full-tree", commit, "--", root])?
		}
		_ => return Err(Error::GitResourceKindMismatch),
	};

	let single = if kind == ResourceKind::GitFile { root } else { None };
	let files = parse_listing(operation, workspace, &listing, commit.len(), single)?;
	Ok(Discovery {
		files,
		retrieval,
		unselected_bytes_transferred: 0,
		cache_staged: None,
	})
}

/// Extracts bytes directly from Git objects, without checkout, filters, or hooks.
impl GitBlob {
	pub(crate) fn open(self) -> Result<File> {
		self.workspace.blob(&self.oid, self.size)
	}
}

// region:    --- Support

fn parse_listing(
	operation: &Operation,
	workspace: Arc<GitWorkspace>,
	listing: &[u8],
	oid_len: usize,
	single: Option<&str>,
) -> Result<Vec<(ContentPath, SourceFile<GitBlob>)>> {
	let mut files = Vec::new();
	if listing.is_empty() {
		return if single.is_some() {
			Err(Error::GitPathUnavailable)
		} else {
			Ok(files)
		};
	}
	let records = listing.strip_suffix(b"\0").ok_or(Error::GitRetrievalFailed)?;
	if single.is_some() && records.contains(&0) {
		return Err(Error::GitRetrievalFailed);
	}

	for record in records.split(|byte| *byte == 0) {
		operation.check_deadline()?;
		let record = std::str::from_utf8(record).map_err(|_| Error::GitRetrievalFailed)?;
		let (metadata, name) = record.split_once('\t').ok_or(Error::GitRetrievalFailed)?;
		let mut fields = metadata.split_ascii_whitespace();
		let (Some(mode), Some(kind), Some(oid), Some(size), None) = (
			fields.next(),
			fields.next(),
			fields.next(),
			fields.next(),
			fields.next(),
		) else {
			return Err(Error::GitRetrievalFailed);
		};
		if oid.len() != oid_len || !is_oid(oid) || single.is_some_and(|path| name != path) {
			return Err(Error::GitRetrievalFailed);
		}
		let size = match (mode, kind) {
			("100644" | "100755", "blob") => size.parse::<u64>().map_err(|_| Error::GitRetrievalFailed)?,
			("120000", "blob") | ("160000", "commit") if single.is_none() => continue,
			_ => return Err(Error::GitResourceKindMismatch),
		};
		if name.split('/').any(is_git_metadata) {
			return Err(Error::GitRetrievalFailed);
		}
		let path = if single.is_some() {
			ContentPath::from_filename(name.rsplit('/').next().ok_or(Error::GitPathUnavailable)?)?
		} else {
			ContentPath::from_slash_path(name)?
		};
		let value = GitBlob {
			workspace: Arc::clone(&workspace),
			oid: oid.to_owned(),
			size,
		};
		files.push((
			path,
			SourceFile {
				exact_size: Some(size),
				value,
			},
		));
	}
	Ok(files)
}

fn is_git_metadata(component: &str) -> bool {
	component.nfkc().collect::<String>().eq_ignore_ascii_case(".git")
}

// endregion: --- Support

// region:    --- Tests

#[cfg(test)]
#[path = "content_tests.rs"]
mod tests;

// endregion: --- Tests
