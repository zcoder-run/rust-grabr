use crate::engine::{CacheStaged, Discovery, FetchTarget, Operation};
use super::{CacheKey, CacheRecord, Validator};
use super::{filename, media_is_html, prefix_is_html, single_header};
use crate::engine::{Content, ContentPath, RetrievalMetadata, SourceBinding, SourceFile, read_error};
use crate::{Error, ResourceKind, Result};
use bytes::{Buf, Bytes};
use reqwest::header::{ACCEPT_ENCODING, CONTENT_DISPOSITION, CONTENT_ENCODING, CONTENT_RANGE, LOCATION};
use reqwest::{Client, Response, StatusCode};
use std::fs::File;
use std::io::{self, Cursor, Read};
use std::time::{Duration, Instant};
use tokio::runtime::Handle;
use url::Url;

pub(in crate::fetch::web) struct HttpInput {
	url: Url,
	auth: Option<(String, String)>,
	key: CacheKey,
}

pub(in crate::fetch::web) enum HttpBody {
	Cached(File),
	Remote(Box<dyn Read + Send>),
}

struct NetworkReader {
	response: Response,
	pending: Bytes,
	runtime: Handle,
	deadline: Option<Instant>,
}

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const READ_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_REDIRECTS: usize = 8;
const PREFIX_LIMIT: u64 = 8 * 1024;

pub(in crate::fetch::web) fn prepare(mut url: Url) -> Result<(HttpInput, SourceBinding, String)> {
	url.set_fragment(None);
	let binding = SourceBinding::http(url.as_str())?;
	let key = CacheKey::for_url(&url);
	let auth = if has_credentials(&url) {
		let decode = |value: &str| {
			percent_encoding::percent_decode_str(value).decode_utf8().map(|value| value.into_owned()).map_err(|_| {
				Error::InvalidConfiguration("expected an HTTP(S) source URL with a host".into())
			})
		};
		Some((decode(url.username())?, decode(url.password().unwrap_or_default())?))
	} else {
		None
	};
	url.set_password(None).map_err(|_| Error::InvalidConfiguration("expected an HTTP(S) source URL with a host".into()))?;
	url.set_username("").map_err(|_| Error::InvalidConfiguration("expected an HTTP(S) source URL with a host".into()))?;
	let source = format!("{}{}", url.origin().ascii_serialization(), url.path());
	Ok((HttpInput { url, auth, key }, binding, source))
}

pub(in crate::fetch::web) fn is_web_url(url: &Url) -> bool {
	matches!(url.scheme(), "http" | "https") && url.has_host()
}

pub(in crate::fetch::web) fn open(body: HttpBody) -> Result<Content<Box<dyn Read>>> {
	let (reader, transferred): (Box<dyn Read>, bool) = match body {
		HttpBody::Cached(file) => (Box::new(file), false),
		HttpBody::Remote(reader) => (reader, true),
	};
	Ok(Content::Read { reader, transferred })
}

pub(in crate::fetch::web) fn discover(
	operation: &Operation,
	target: &mut FetchTarget,
	input: HttpInput,
	runtime: &Handle,
) -> Result<Discovery<HttpBody>> {
	let client = Client::builder()
		.redirect(reqwest::redirect::Policy::none())
		.referer(false)
		.no_gzip()
		.no_brotli()
		.no_deflate()
		.no_zstd()
		.connect_timeout(CONNECT_TIMEOUT)
		.read_timeout(READ_TIMEOUT)
		.build()
		.map_err(|error| transport_error(operation.deadline(), &error))?;

	let cached = CacheRecord::load(&target.destination, &input.key);
	let (mut response, mut conditional) = runtime.block_on(send(operation, &client, &input, cached.as_ref()))?;
	if response.status() == StatusCode::NOT_MODIFIED {
		if !conditional {
			return Err(Error::HttpStatus(response.status().as_u16()));
		}
		if let Some(record) = cached
			&& record.accepts_not_modified(response.headers())
			&& let Some(file) = record.open_verified(&target.destination, operation)?
		{
			target.kind = web_kind(record.html);
			return Ok(discovery(record.path, Some(record.size), HttpBody::Cached(file), 0, None));
		}
		drop(response);
		(response, conditional) = runtime.block_on(send(operation, &client, &input, None))?;
		debug_assert!(!conditional);
	}
	operation.check_deadline()?;
	let status = response.status();
	if !status.is_success() {
		return Err(Error::HttpStatus(status.as_u16()));
	}
	if status == StatusCode::PARTIAL_CONTENT
		|| response.headers().contains_key(CONTENT_RANGE)
		|| (response.headers().contains_key(CONTENT_ENCODING)
			&& !single_header(response.headers(), CONTENT_ENCODING).is_some_and(|value| value.eq_ignore_ascii_case("identity")))
	{
		return Err(Error::InvalidHttpResponse);
	}

	let exact_size = response.content_length();
	let final_key = CacheKey::for_url(response.url());
	let suggested = single_header(response.headers(), CONTENT_DISPOSITION).map(str::to_owned);
	let validator = Validator::from_response(response.headers());
	let media = media_is_html(response.headers());
	let final_url = response.url().clone();
	let mut stream = NetworkReader {
		response,
		pending: Bytes::new(),
		runtime: runtime.clone(),
		deadline: operation.deadline(),
	};

	let mut prefix = Vec::new();
	let html = if let Some(html) = media {
		html
	} else {
		(&mut stream).take(PREFIX_LIMIT).read_to_end(&mut prefix).map_err(read_error)?;
		prefix_is_html(&prefix)
	};
	operation.check_deadline()?;
	let path = filename(suggested.as_deref(), &final_url, html)?;
	let selected = operation.selection.matches(&path);
	let unselected_bytes = if selected {
		0
	} else {
		u64::try_from(prefix.len()).map_err(|_| Error::AccountingOverflow)?
	};
	let cache_staged: Option<CacheStaged> = validator.map(|validator| {
		let key = input.key;
		let callback: CacheStaged = Box::new(move |destination, batch| {
			if let [file] = batch.files.as_slice() {
				CacheRecord::store(destination, key, final_key, validator, html, file);
			}
		});
		callback
	});
	if cache_staged.is_none() {
		CacheRecord::invalidate(&target.destination);
	}

	target.kind = web_kind(html);
	let body = HttpBody::Remote(Box::new(Read::chain(Cursor::new(prefix), stream)));
	Ok(discovery(path, exact_size, body, unselected_bytes, cache_staged))
}

fn discovery(
	path: ContentPath,
	exact_size: Option<u64>,
	body: HttpBody,
	unselected_bytes_transferred: u64,
	cache_staged: Option<CacheStaged>,
) -> Discovery<HttpBody> {
	Discovery {
		files: vec![(path, SourceFile { exact_size, value: body })],
		retrieval: RetrievalMetadata::None,
		unselected_bytes_transferred,
		cache_staged,
	}
}

async fn send(
	operation: &Operation,
	client: &Client,
	input: &HttpInput,
	cache: Option<&CacheRecord>,
) -> Result<(Response, bool)> {
	let mut url = input.url.clone();
	for hop in 0..=MAX_REDIRECTS {
		operation.check_deadline()?;
		let mut request = client.get(url.clone()).header(ACCEPT_ENCODING, "identity");
		if let Some(deadline) = operation.deadline() {
			request = request.timeout(deadline.checked_duration_since(Instant::now()).ok_or(Error::Timeout)?);
		}
		if url.origin() == input.url.origin()
			&& let Some((user, password)) = &input.auth
		{
			request = request.basic_auth(user, Some(password));
		}
		let validator = cache.filter(|record| record.applies_to(&url)).map(|record| &record.validator);
		if let Some(validator) = validator {
			request = validator.apply(request);
		}
		let response = request.send().await.map_err(|error| transport_error(operation.deadline(), &error))?;
		if !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
			return Ok((response, validator.is_some()));
		}
		if hop == MAX_REDIRECTS {
			return Err(Error::HttpRedirect);
		}

		let location = single_header(response.headers(), LOCATION).ok_or(Error::HttpRedirect)?;
		let mut next = url.join(location).map_err(|_| Error::HttpRedirect)?;
		if !is_web_url(&next) || has_credentials(&next) || (url.scheme() == "https" && next.scheme() == "http") {
			return Err(Error::HttpRedirect);
		}
		next.set_fragment(None);
		url = next;
	}
	Err(Error::HttpRedirect)
}

/// Streams HTTP content from a blocking staging worker using the caller's Tokio runtime.
impl Read for NetworkReader {
	fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
		if buffer.is_empty() {
			return Ok(0);
		}
		while self.pending.is_empty() {
			if self.deadline.is_some_and(|deadline| Instant::now() >= deadline) {
				return Err(io::Error::other(Error::Timeout));
			}
			let next = self.runtime.block_on(self.response.chunk())
				.map_err(|error| io::Error::other(transport_error(self.deadline, &error)))?;
			let Some(chunk) = next else {
				return Ok(0);
			};
			self.pending = chunk;
		}
		let count = buffer.len().min(self.pending.len());
		self.pending.copy_to_slice(&mut buffer[..count]);
		Ok(count)
	}
}

fn transport_error(deadline: Option<Instant>, error: &reqwest::Error) -> Error {
	if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
		Error::Timeout
	} else {
		Error::HttpTransport { timeout: error.is_timeout() }
	}
}

fn web_kind(html: bool) -> ResourceKind {
	if html { ResourceKind::WebPage } else { ResourceKind::WebFile }
}

fn has_credentials(url: &Url) -> bool {
	!url.username().is_empty() || url.password().is_some()
}
