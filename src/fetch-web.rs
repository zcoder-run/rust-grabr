use crate::destination::Destination;
use crate::execution::{CacheStaged, Discovery, FetchTarget, execute};
use crate::git_content::{self, GitBlob};
use crate::git_source::{self, ResolvedGit};
use crate::http_cache::{CacheKey, CacheRecord, Validator};
use crate::http_response::{filename, media_is_html, prefix_is_html, single_header};
use crate::manifest::{RetrievalMetadata, SourceBinding};
use crate::operation::{Content, Operation, SourceFile, read_error};
use crate::selection::ContentPath;
use crate::{Error, FetchResult, FetchWebParams, ResourceKind, Result, WebStrategy};
use bytes::{Buf, Bytes};
use reqwest::header::{ACCEPT_ENCODING, CONTENT_DISPOSITION, CONTENT_ENCODING, CONTENT_RANGE, LOCATION};
use reqwest::{Client, Response, StatusCode};
use simple_fs::SPath;
use std::fs::File;
use std::io::{self, Chain, Cursor, Read};
use std::time::{Duration, Instant};
use tokio::runtime::Handle;
use url::Url;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const READ_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_REDIRECTS: usize = 8;
const PREFIX_LIMIT: u64 = 8 * 1024;

/// Fetches and synchronizes an HTTP(S) resource or Git selection without transforming its bytes.
///
/// Run this future on Tokio with I/O and time enabled. Git retrieval requires `git`
/// on `PATH`; use [`WebStrategy::Http`] to download a Git provider's web page instead.
pub async fn fetch_web(params: FetchWebParams) -> Result<FetchResult> {
	let FetchWebParams { url, dest_dir, options, strategy } = params;
	let runtime = Handle::current();
	execute(
		options,
		move |operation| prepare(operation, &url, &dest_dir, strategy),
		move |operation, target, input| match input {
			WebInput::Http(input) => discover(operation, target, input, &runtime),
			WebInput::Git(input) => Ok(git_content::discover(operation, input)?.map(Body::Git)),
		},
		open,
	).await
}

// region:    --- Support

enum WebInput {
	Http(HttpInput),
	Git(ResolvedGit),
}

struct HttpInput {
	url: Url,
	auth: Option<(String, String)>,
	key: CacheKey,
}

enum Body {
	Cached(File),
	Remote(Box<Chain<Cursor<Vec<u8>>, NetworkReader>>),
	Git(GitBlob),
}

struct NetworkReader {
	response: Response,
	pending: Bytes,
	runtime: Handle,
	deadline: Option<Instant>,
}

fn prepare(operation: &Operation, raw: &str, dest_dir: &SPath, strategy: WebStrategy) -> Result<(FetchTarget, WebInput)> {
	let invalid = || Error::InvalidConfiguration("expected an HTTP(S) source URL with a host".into());
	let mut url = Url::parse(raw).map_err(|_| invalid())?;
	if !is_web_url(&url) {
		return Err(invalid());
	}
	if let Some(location) = git_source::detect(&url, strategy)? {
		let git = git_source::resolve(location, operation.deadline())?;
		let target = git_content::target(operation, dest_dir, &git)?;
		return Ok((target, WebInput::Git(git)));
	}

	url.set_fragment(None);
	let binding = SourceBinding::http(url.as_str())?;
	let key = CacheKey::for_url(&url);
	let auth = if has_credentials(&url) {
		let decode = |value: &str| {
			percent_encoding::percent_decode_str(value).decode_utf8().map(|value| value.into_owned()).map_err(|_| invalid())
		};
		Some((decode(url.username())?, decode(url.password().unwrap_or_default())?))
	} else {
		None
	};
	url.set_password(None).map_err(|_| invalid())?;
	url.set_username("").map_err(|_| invalid())?;
	let source = format!("{}{}", url.origin().ascii_serialization(), url.path());
	let destination = Destination::acquire(dest_dir, &operation.options, None)?;
	let target = FetchTarget { destination, binding, source, kind: ResourceKind::WebFile };
	Ok((target, WebInput::Http(HttpInput { url, auth, key })))
}

fn open(body: Body) -> Result<Content<Box<dyn Read>>> {
	let (reader, transferred): (Box<dyn Read>, bool) = match body {
		Body::Cached(file) => (Box::new(file), false),
		Body::Remote(reader) => (reader, true),
		Body::Git(blob) => (Box::new(blob.open()?), true),
	};
	Ok(Content::Read { reader, transferred })
}

fn discover(
	operation: &Operation,
	target: &mut FetchTarget,
	input: HttpInput,
	runtime: &Handle,
) -> Result<Discovery<Body>> {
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
			return Ok(discovery(record.path, Some(record.size), Body::Cached(file), 0, None));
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
	let body = Body::Remote(Box::new(Read::chain(Cursor::new(prefix), stream)));
	Ok(discovery(path, exact_size, body, unselected_bytes, cache_staged))
}

fn discovery(
	path: ContentPath,
	exact_size: Option<u64>,
	body: Body,
	unselected_bytes_transferred: u64,
	cache_staged: Option<CacheStaged>,
) -> Discovery<Body> {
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

fn is_web_url(url: &Url) -> bool {
	matches!(url.scheme(), "http" | "https") && url.has_host()
}

fn has_credentials(url: &Url) -> bool {
	!url.username().is_empty() || url.password().is_some()
}

// endregion: --- Support
