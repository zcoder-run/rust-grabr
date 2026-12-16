#![doc = include_str!("../../../../docs/rustdoc/fetch/web/http/cache.md")]

use super::{media_is_html, single_header};
use crate::engine::{
	ContentPath, Destination, Operation, StagedFile, deserialize_path, is_redirect, serialize_path,
	validate_target_names, write_state,
};
use crate::support::hash::hash_reader;
use crate::{Error, Result};
use reqwest::RequestBuilder;
use reqwest::header::{
	CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_TYPE, ETAG, HeaderMap, HeaderName, HeaderValue, IF_MODIFIED_SINCE,
	IF_NONE_MATCH, LAST_MODIFIED, VARY,
};
use serde::{Deserialize, Serialize};
use simple_fs::SPath;
use std::fs::{self, File};
use std::io::{Read, Seek};
use tempfile::TempDir;
use url::Url;

const BODY: &str = "http-cache-body";
const VERSION: u32 = 2;

/// Disposable metadata, bound to both the requested resource and the effective request URL.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CacheRecord {
	version: u32,
	requested: CacheKey,
	effective: CacheKey,
	pub(crate) validator: Validator,
	pub(crate) html: bool,

	#[serde(serialize_with = "serialize_path", deserialize_with = "deserialize_path")]
	pub(crate) path: ContentPath,

	pub(crate) size: u64,
	hash: String,
}

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(transparent)]
pub(crate) struct CacheKey(String);

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Validator {
	ETag(String),
	LastModified(String),
}

/// Construction
impl CacheKey {
	pub(super) fn for_url_with_binding(key: &Self) -> Self {
		key.clone()
	}

	pub(crate) fn for_url(url: &Url) -> Self {
		let mut hash = blake3::Hasher::new_derive_key("grabr HTTP cache URL v1");
		hash.update(url.as_str().as_bytes());
		Self(hash.finalize().to_hex().to_string())
	}
}

/// Cache access under the destination lease
impl CacheRecord {
	pub(crate) fn load(destination: &Destination, key: &CacheKey) -> Option<Self> {
		let dir = destination.checked_cache_dir().ok()?;
		let file = regular_file(&dir.join(key.record_name()))?;
		if file.metadata().ok()?.len() > 64 * 1024 {
			return None;
		}
		let record: Self = serde_json::from_reader(std::io::BufReader::new(file.take(64 * 1024))).ok()?;
		if record.version != VERSION || record.requested != *key || !record.validator.valid() {
			return None;
		}
		validate_target_names([&record.path]).ok()?;
		blake3::Hash::from_hex(&record.hash).ok()?;
		blake3::Hash::from_hex(&record.effective.0).ok()?;
		Some(record)
	}

	pub(crate) fn applies_to(&self, url: &Url) -> bool {
		self.effective == CacheKey::for_url(url)
	}

	pub(crate) fn accepts_not_modified(&self, headers: &HeaderMap) -> bool {
		cacheable(headers)
			&& !headers.contains_key(CONTENT_DISPOSITION)
			&& (!headers.contains_key(CONTENT_TYPE) || media_is_html(headers) == Some(self.html))
			&& (!headers.contains_key(self.validator.response_header())
				|| single_header(headers, self.validator.response_header()) == Some(self.validator.value()))
	}

	pub(crate) fn open_verified(&self, destination: &Destination, operation: &Operation) -> Result<Option<File>> {
		operation.check_deadline()?;
		let dir = destination.checked_cache_dir()?;
		let Some(mut file) = regular_file(&dir.join(self.requested.body_name())) else {
			return Ok(None);
		};
		if file.metadata().map(|meta| meta.len()).ok() != Some(self.size) {
			return Ok(None);
		}

		let hash = match hash_reader(&mut file, self.size, || operation.check_deadline()) {
			Ok(Some(hash)) => hash,
			Ok(None) | Err(Error::Io(_)) => return Ok(None),
			Err(error) => return Err(error),
		};
		if hash.to_hex().as_str() != self.hash || file.rewind().is_err() {
			return Ok(None);
		}
		Ok(Some(file))
	}

	pub(crate) fn store(
		destination: &Destination,
		requested: CacheKey,
		effective: CacheKey,
		validator: Validator,
		html: bool,
		file: &StagedFile,
	) {
		let record = Self {
			version: VERSION,
			requested,
			effective,
			validator,
			html,
			path: file.path.clone(),
			size: file.logical_size,
			hash: file.hash.to_hex().to_string(),
		};
		// A crash between the two replacements leaves a cache miss, not an ownership change.
		let _ = (|| -> Result<()> {
			let Some(payload) = &file.payload else {
				return Ok(());
			};
			let dir = destination.checked_cache_dir()?;
			let workspace = TempDir::new_in(dir.as_std_path())?;
			let temporary = SPath::from_std_path(workspace.path())
				.map_err(crate::Error::custom_from_err)?
				.join(BODY);
			fs::hard_link(payload.path.as_std_path(), temporary.as_std_path())?;
			fs::rename(
				temporary.as_std_path(),
				dir.join(record.requested.body_name()).as_std_path(),
			)?;
			write_state(
				destination,
				&record.requested.record_name(),
				&record,
				Destination::checked_cache_dir,
			)
		})();
	}

	pub(crate) fn invalidate(destination: &Destination, key: &CacheKey) {
		if let Ok(dir) = destination.checked_cache_dir() {
			let _ = fs::remove_file(dir.join(key.record_name()).as_std_path());
			let _ = fs::remove_file(dir.join(key.body_name()).as_std_path());
		}
	}
}

/// HTTP validator selection and use
impl Validator {
	pub(crate) fn from_response(headers: &HeaderMap) -> Option<Self> {
		if !cacheable(headers) {
			return None;
		}
		single_header(headers, ETAG)
			.map(|value| Self::ETag(value.to_owned()))
			.filter(Self::valid)
			.or_else(|| {
				single_header(headers, LAST_MODIFIED)
					.map(|value| Self::LastModified(value.to_owned()))
					.filter(Self::valid)
			})
	}

	pub(crate) fn apply(&self, request: RequestBuilder) -> RequestBuilder {
		let name = match self {
			Self::ETag(_) => IF_NONE_MATCH,
			Self::LastModified(_) => IF_MODIFIED_SINCE,
		};
		request.header(name, self.value())
	}
}

// region:    --- Support

/// Cache filenames derived from the requested URL digest
impl CacheKey {
	fn record_name(&self) -> String {
		format!("http-{}.json", self.0)
	}

	fn body_name(&self) -> String {
		format!("http-{}.body", self.0)
	}
}

/// Validator syntax and header mapping
impl Validator {
	fn valid(&self) -> bool {
		if self.value().len() > 4096 || HeaderValue::from_str(self.value()).is_err() {
			return false;
		}
		match self {
			Self::ETag(value) => {
				let quoted = value.strip_prefix("W/").unwrap_or(value);
				quoted
					.strip_prefix('"')
					.and_then(|tag| tag.strip_suffix('"'))
					.is_some_and(|tag| tag.bytes().all(|byte| byte == b'!' || (b'#'..=b'~').contains(&byte)))
			}
			Self::LastModified(value) => httpdate::parse_http_date(value).is_ok(),
		}
	}

	fn value(&self) -> &str {
		match self {
			Self::ETag(value) | Self::LastModified(value) => value,
		}
	}

	fn response_header(&self) -> HeaderName {
		match self {
			Self::ETag(_) => ETAG,
			Self::LastModified(_) => LAST_MODIFIED,
		}
	}
}

fn cacheable(headers: &HeaderMap) -> bool {
	!headers.get_all(CACHE_CONTROL).iter().any(|value| {
		value.to_str().map_or(true, |value| {
			value.split(',').any(|item| item.trim().eq_ignore_ascii_case("no-store"))
		})
	}) && !headers.get_all(VARY).iter().any(|value| {
		value
			.to_str()
			.map_or(true, |value| value.split(',').any(|item| item.trim() == "*"))
	})
}

fn regular_file(path: &SPath) -> Option<File> {
	let metadata = fs::symlink_metadata(path.as_std_path()).ok()?;
	if !metadata.is_file() || is_redirect(&metadata) {
		return None;
	}
	File::open(path.as_std_path()).ok()
}

// endregion: --- Support
