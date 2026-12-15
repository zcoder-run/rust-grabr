#![doc = include_str!("../../../docs/rustdoc/engine/sync/manifest.md")]

use super::super::destination::{Destination, is_redirect, sync_directory, validate_target_names};
use super::super::selection::{ContentPath, check_path_collisions};
use crate::{Error, Result};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use simple_fs::SPath;
use std::fs::{self, File};
use std::io::{self, BufReader, Write};
use tempfile::NamedTempFile;
use url::Url;

const VERSION: u32 = 1;
const FILE_NAME: &str = "manifest.json";

/// Durable ownership, kept separately from disposable retrieval data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Manifest {
	version: u32,
	destination: String,
	source: SourceBinding,
	pub(crate) retrieval: RetrievalMetadata,
	pub(crate) files: Vec<ManagedFile>,
}

/// The last verified installed content, independent of retrieval metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ManagedFile {
	#[serde(serialize_with = "serialize_path", deserialize_with = "deserialize_path")]
	pub(crate) path: ContentPath,

	pub(crate) size: u64,

	#[serde(with = "hash_hex")]
	pub(crate) hash: blake3::Hash,
}

/// Stable locator; raw remote identity material is never stored here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SourceBinding {
	kind: SourceKind,

	#[serde(with = "hash_hex")]
	digest: blake3::Hash,
}

/// Git roots are repository-relative and already resolved by the source adapter.
pub(crate) enum GitSelection<'a> {
	Repository,
	Tree(&'a str),
	File(&'a str),
}

/// S3 selection before mapping any object names to local paths.
pub(crate) enum S3Selection<'a> {
	Bucket,
	Prefix(&'a str),
	Key(&'a str),
}

/// Mutable retrieval metadata. HTTP validators and reusable payloads belong in the cache.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum RetrievalMetadata {
	None,
	Git {
		#[serde(with = "hash_hex")]
		selector: blake3::Hash,

		commit: String,
	},
}

/// Opening and persistence under a held destination lease
impl Manifest {
	/// Missing state gives an empty baseline, never ownership of existing files.
	pub(crate) fn load(destination: &Destination, source: &SourceBinding) -> Result<Self> {
		let path = destination.checked_state_dir()?.join(FILE_NAME);
		Ok(read_manifest(&path, destination, source)?.unwrap_or_else(|| Self {
			version: VERSION,
			destination: destination.identity.clone(),
			source: source.clone(),
			retrieval: RetrievalMetadata::None,
			files: Vec::new(),
		}))
	}

	/// Validates and sorts the baseline before replacing state. Returns whether it wrote.
	pub(crate) fn save(&mut self, destination: &Destination) -> Result<bool> {
		let dir = destination.checked_state_dir()?;
		let path = dir.join(FILE_NAME);
		self.validate(&path, destination)?;
		if read_manifest(&path, destination, &self.source)?.as_ref() == Some(self) {
			return Ok(false);
		}

		write_state(destination, FILE_NAME, self, Destination::checked_state_dir)?;
		Ok(true)
	}
}

/// Persists a state record atomically under the destination lease.
pub(crate) fn write_state(
	destination: &Destination,
	name: &str,
	value: &impl Serialize,
	checked_dir: impl Fn(&Destination) -> Result<SPath>,
) -> Result<()> {
	let dir = checked_dir(destination)?;
	let path = dir.join(name);
	let mut temp = NamedTempFile::new_in(dir.as_std_path()).map_err(|err| state_io(&path, err))?;
	serde_json::to_writer_pretty(temp.as_file_mut(), value).map_err(|err| state_json_error(&path, err))?;
	temp.write_all(b"\n").map_err(|err| state_io(&path, err))?;
	temp.as_file().sync_all().map_err(|err| state_io(&path, err))?;
	checked_dir(destination)?;
	temp.persist(path.as_std_path()).map_err(|err| state_io(&path, err.error))?;
	sync_directory(&dir).map_err(|err| state_io(&dir, err))
}

/// Binding constructors
impl SourceBinding {
	pub(crate) fn local(resolved: &SPath, is_directory: bool) -> Result<Self> {
		if !resolved.is_absolute() {
			return Err(Error::InvalidConfiguration(
				"local binding requires a resolved absolute source path".into(),
			));
		}
		let kind = if is_directory {
			SourceKind::LocalDirectory
		} else {
			SourceKind::LocalFile
		};
		Ok(Self {
			kind,
			digest: identity_digest([resolved.as_str()]),
		})
	}

	pub(crate) fn http(requested: &str) -> Result<Self> {
		let url = normalized_web_url(requested, true)?;
		Ok(Self {
			kind: SourceKind::Http,
			digest: identity_digest([url.as_str()]),
		})
	}

	pub(crate) fn git(repository: &str, selection: GitSelection<'_>) -> Result<Self> {
		let url = normalized_web_url(repository, false)?;
		let (kind, root) = match selection {
			GitSelection::Repository => (SourceKind::GitRepository, ""),
			GitSelection::Tree(root) if !root.is_empty() => (SourceKind::GitTree, root),
			GitSelection::File(path) if !path.is_empty() => (SourceKind::GitFile, path),
			_ => {
				return Err(Error::InvalidConfiguration(
					"Git selection requires a repository-relative path".into(),
				));
			}
		};
		Ok(Self {
			kind,
			digest: identity_digest([url.as_str(), root]),
		})
	}

	pub(crate) fn s3(endpoint: &str, bucket: &str, selection: S3Selection<'_>) -> Result<Self> {
		let url = normalized_web_url(endpoint, false)?;
		if bucket.is_empty() {
			return Err(Error::InvalidConfiguration("S3 binding requires a bucket".into()));
		}
		let (kind, digest) = match selection {
			S3Selection::Bucket | S3Selection::Prefix("") => {
				(SourceKind::S3Bucket, identity_digest([url.as_str(), bucket]))
			}
			S3Selection::Prefix(prefix) => {
				let normalized;
				let prefix = if prefix.ends_with('/') {
					prefix
				} else {
					normalized = format!("{prefix}/");
					&normalized
				};
				(SourceKind::S3Prefix, identity_digest([url.as_str(), bucket, prefix]))
			}
			S3Selection::Key(key) if !key.is_empty() => {
				(SourceKind::S3Object, identity_digest([url.as_str(), bucket, key]))
			}
			S3Selection::Key(_) => return Err(Error::InvalidConfiguration("S3 exact key is empty".into())),
		};
		Ok(Self { kind, digest })
	}
}

/// Revision metadata constructors
impl RetrievalMetadata {
	pub(crate) fn git(selector: Option<&str>, commit: &str) -> Result<Self> {
		let commit = commit.to_ascii_lowercase();
		if !valid_commit(&commit) || selector == Some("") {
			return Err(Error::InvalidConfiguration("invalid Git revision metadata".into()));
		}
		let selector = selector.map_or_else(|| identity_digest([]), |selector| identity_digest([selector]));
		Ok(Self::Git { selector, commit })
	}
}

// region:    --- Support

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum SourceKind {
	LocalFile,
	LocalDirectory,
	Http,
	GitRepository,
	GitTree,
	GitFile,
	S3Bucket,
	S3Prefix,
	S3Object,
}

/// Structural checks shared by reads and writes
impl Manifest {
	fn validate(&mut self, path: &SPath, destination: &Destination) -> Result<()> {
		if self.version != VERSION || self.destination != destination.identity {
			return Err(Error::InvalidState(path.clone()));
		}
		if let RetrievalMetadata::Git { commit, .. } = &self.retrieval
			&& (!matches!(
				self.source.kind,
				SourceKind::GitRepository | SourceKind::GitTree | SourceKind::GitFile
			) || !valid_commit(commit))
		{
			return Err(Error::InvalidState(path.clone()));
		}

		let paths = || self.files.iter().map(|file| &file.path);
		check_path_collisions(paths())
			.and_then(|()| validate_target_names(paths()))
			.map_err(|_| Error::InvalidState(path.clone()))?;
		self.files
			.sort_unstable_by(|left, right| left.path.as_path().as_str().cmp(right.path.as_path().as_str()));
		Ok(())
	}
}

fn read_manifest(path: &SPath, destination: &Destination, source: &SourceBinding) -> Result<Option<Manifest>> {
	match fs::symlink_metadata(path.as_std_path()) {
		Ok(meta) if meta.is_file() && !is_redirect(&meta) => {}
		Ok(_) => return Err(Error::InvalidState(path.clone())),
		Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
		Err(err) => return Err(state_io(path, err)),
	}
	let file = File::open(path.as_std_path()).map_err(|err| state_io(path, err))?;
	let mut manifest: Manifest =
		serde_json::from_reader(BufReader::new(file)).map_err(|err| state_json_error(path, err))?;
	manifest.validate(path, destination)?;
	if &manifest.source != source {
		return Err(Error::SourceMismatch(path.clone()));
	}
	Ok(Some(manifest))
}

fn identity_digest<'a>(parts: impl IntoIterator<Item = &'a str>) -> blake3::Hash {
	let mut hasher = blake3::Hasher::new_derive_key("grabr manifest source identity v1");
	for part in parts {
		hasher.update(blake3::hash(part.as_bytes()).as_bytes());
	}
	hasher.finalize()
}

fn normalized_web_url(raw: &str, retain_userinfo: bool) -> Result<Url> {
	let invalid = || Error::InvalidConfiguration("invalid HTTP(S) source locator".into());
	let mut url = Url::parse(raw).map_err(|_| invalid())?;
	if !matches!(url.scheme(), "http" | "https") || !url.has_host() {
		return Err(invalid());
	}
	url.set_fragment(None);
	if !retain_userinfo {
		url.set_password(None).map_err(|_| invalid())?;
		url.set_username("").map_err(|_| invalid())?;
	}
	Ok(url)
}

fn valid_commit(commit: &str) -> bool {
	matches!(commit.len(), 40 | 64) && commit.bytes().all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

pub(crate) fn serialize_path<S: Serializer>(
	path: &ContentPath,
	serializer: S,
) -> core::result::Result<S::Ok, S::Error> {
	serializer.serialize_str(path.as_path().as_str())
}

pub(crate) fn deserialize_path<'de, D: Deserializer<'de>>(
	deserializer: D,
) -> core::result::Result<ContentPath, D::Error> {
	let raw = String::deserialize(deserializer)?;
	ContentPath::from_slash_path(&raw).map_err(|_| serde::de::Error::custom("invalid managed path"))
}

pub(crate) fn state_io(path: &SPath, source: io::Error) -> Error {
	Error::Filesystem {
		path: path.clone(),
		source,
	}
}

pub(crate) fn state_json_error(path: &SPath, error: serde_json::Error) -> Error {
	match error.io_error_kind() {
		Some(kind) => state_io(path, io::Error::from(kind)),
		None => Error::InvalidState(path.clone()),
	}
}

mod hash_hex {
	use serde::{Deserialize, Deserializer, Serializer};

	pub(super) fn serialize<S: Serializer>(hash: &blake3::Hash, serializer: S) -> Result<S::Ok, S::Error> {
		serializer.serialize_str(hash.to_hex().as_str())
	}

	pub(super) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<blake3::Hash, D::Error> {
		let hex = String::deserialize(deserializer)?;
		let hash = blake3::Hash::from_hex(&hex).map_err(|_| serde::de::Error::custom("invalid BLAKE3 digest"))?;
		if hash.to_hex().as_str() != hex {
			return Err(serde::de::Error::custom("noncanonical BLAKE3 digest"));
		}
		Ok(hash)
	}
}

// endregion: --- Support

// region:    --- Tests

#[cfg(test)]
#[path = "manifest-tests.rs"]
mod tests;

// endregion: --- Tests
