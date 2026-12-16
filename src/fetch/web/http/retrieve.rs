#![doc = include_str!("../../../../docs/rustdoc/fetch/web/http/retrieve.md")]

use super::response::{archive_extension, archive_extension_from_prefix, decode_utf8};
use super::throttle::RequestThrottle;
use super::{CacheKey, CacheRecord, Validator};
use super::{filename, media_is_html, prefix_is_html, single_header};
use crate::engine::{CacheStaged, Discovery, FetchTarget, Operation};
use crate::engine::{Content, ContentPath, RetrievalMetadata, SourceBinding, SourceFile, read_error};
use crate::{Error, ResourceKind, Result};
use bytes::{Buf, Bytes};
use reqwest::header::{ACCEPT_ENCODING, CONTENT_DISPOSITION, CONTENT_ENCODING, CONTENT_RANGE, LOCATION};
use reqwest::{Client, Response, StatusCode};
use std::collections::{HashSet, VecDeque};
use std::fs::File;
use std::io::{self, Cursor, Read, Write};
use std::time::{Duration, Instant};
use tempfile::{NamedTempFile, TempPath};
use tokio::runtime::Handle;
use url::Url;

pub(in crate::fetch::web) struct HttpInput {
	url: Url,
	auth: Option<(String, String)>,
	key: CacheKey,
	throttle: RequestThrottle,
}

pub(in crate::fetch::web) enum HttpBody {
	Cached(File),
	Remote(Box<dyn Read + Send>),
	Spooled { path: TempPath, transferred: bool },
}

struct Resource {
	url: Url,
	path: ContentPath,
	html: bool,
	exact_size: Option<u64>,
	prefix_bytes: u64,
	body: HttpBody,
}

struct SpoolReader {
	file: File,
	_path: TempPath,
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
const LINK_INSPECTION_LIMIT: usize = 8 * 1024 * 1024;

pub(in crate::fetch::web) fn prepare(
	mut url: Url,
	throttle_ms: Option<i32>,
) -> Result<(HttpInput, SourceBinding, String)> {
	let throttle = RequestThrottle::new(throttle_ms)?;
	url.set_fragment(None);
	let binding = SourceBinding::http(url.as_str())?;
	let key = CacheKey::for_url(&url);
	let auth = if has_credentials(&url) {
		let decode = |value: &str| {
			percent_encoding::percent_decode_str(value)
				.decode_utf8()
				.map(|value| value.into_owned())
				.map_err(|_| Error::InvalidConfiguration("expected an HTTP(S) source URL with a host".into()))
		};
		Some((decode(url.username())?, decode(url.password().unwrap_or_default())?))
	} else {
		None
	};
	url.set_password(None)
		.map_err(|_| Error::InvalidConfiguration("expected an HTTP(S) source URL with a host".into()))?;
	url.set_username("")
		.map_err(|_| Error::InvalidConfiguration("expected an HTTP(S) source URL with a host".into()))?;
	let source = format!("{}{}", url.origin().ascii_serialization(), url.path());
	Ok((
		HttpInput {
			url,
			auth,
			key,
			throttle,
		},
		binding,
		source,
	))
}

pub(in crate::fetch::web) fn is_web_url(url: &Url) -> bool {
	matches!(url.scheme(), "http" | "https") && url.has_host()
}

pub(in crate::fetch::web) fn open(body: HttpBody) -> Result<Content<Box<dyn Read>>> {
	let (reader, transferred) = into_reader(body)?;
	Ok(Content::Read { reader, transferred })
}

fn into_reader(body: HttpBody) -> Result<(Box<dyn Read>, bool)> {
	let (reader, transferred): (Box<dyn Read>, bool) = match body {
		HttpBody::Cached(file) => (Box::new(file), false),
		HttpBody::Remote(reader) => (reader, true),
		HttpBody::Spooled { path, transferred } => {
			let file = File::open(&path)?;
			(Box::new(SpoolReader { file, _path: path }), transferred)
		}
	};
	Ok((reader, transferred))
}

pub(in crate::fetch::web) fn discover(
	operation: &Operation,
	target: &mut FetchTarget,
	mut input: HttpInput,
	runtime: &Handle,
	max_link_depth: usize,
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
	let start = input.url.clone();
	let (mut response, mut conditional) =
		runtime.block_on(send(operation, &client, &mut input, cached.as_ref(), &start, None))?;
	if response.status() == StatusCode::NOT_MODIFIED {
		if !conditional {
			return Err(Error::HttpStatus(response.status().as_u16()));
		}
		if let Some(record) = cached
			&& record.accepts_not_modified(response.headers())
			&& let Some(file) = record.open_verified(&target.destination, operation)?
		{
			target.kind = web_kind(record.html);
			let root = Resource {
				url: response.url().clone(),
				path: record.path,
				html: record.html,
				exact_size: Some(record.size),
				prefix_bytes: 0,
				body: HttpBody::Cached(file),
			};
			return finish_discovery(operation, &client, &mut input, runtime, max_link_depth, root, None);
		}
		drop(response);
		(response, conditional) = runtime.block_on(send(operation, &client, &mut input, None, &start, None))?;
		debug_assert!(!conditional);
	}

	let final_key = CacheKey::for_url(response.url());
	let validator = Validator::from_response(response.headers());
	let root = response_resource(operation, response, runtime, None)?;
	let cache_staged: Option<CacheStaged> = validator.map(|validator| {
		let key = CacheKey::for_url_with_binding(&input.key);
		let path = root.path.clone();
		let html = root.html;
		let callback: CacheStaged = Box::new(move |destination, batch| {
			if let Some(file) = batch.files.iter().find(|file| file.path == path) {
				CacheRecord::store(destination, key, final_key, validator, html, file);
			}
		});
		callback
	});
	if cache_staged.is_none() {
		CacheRecord::invalidate(&target.destination, &input.key);
	}
	target.kind = web_kind(root.html);
	finish_discovery(
		operation,
		&client,
		&mut input,
		runtime,
		max_link_depth,
		root,
		cache_staged,
	)
}

// region:    --- Support

fn response_resource(
	operation: &Operation,
	response: Response,
	runtime: &Handle,
	scope: Option<&Url>,
) -> Result<Resource> {
	operation.check_deadline()?;
	let status = response.status();
	if !status.is_success() {
		return Err(Error::HttpStatus(status.as_u16()));
	}
	if status == StatusCode::PARTIAL_CONTENT
		|| response.headers().contains_key(CONTENT_RANGE)
		|| (response.headers().contains_key(CONTENT_ENCODING)
			&& !single_header(response.headers(), CONTENT_ENCODING)
				.is_some_and(|value| value.eq_ignore_ascii_case("identity")))
	{
		return Err(Error::InvalidHttpResponse);
	}

	let exact_size = response.content_length();
	let suggested = single_header(response.headers(), CONTENT_DISPOSITION).map(str::to_owned);
	let media = media_is_html(response.headers());
	let mut extension = archive_extension(response.headers());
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
		let html = prefix_is_html(&prefix);
		if !html {
			extension = archive_extension_from_prefix(&prefix);
		}
		html
	};
	operation.check_deadline()?;
	let mut path = filename(suggested.as_deref(), &final_url, html, extension)?;
	if let Some(root) = scope {
		path = scoped_path(&final_url, root, &path)?;
	}
	let prefix_bytes = u64::try_from(prefix.len()).map_err(|_| Error::AccountingOverflow)?;
	let body = HttpBody::Remote(Box::new(Read::chain(Cursor::new(prefix), stream)));
	Ok(Resource {
		url: final_url,
		path,
		html,
		exact_size,
		prefix_bytes,
		body,
	})
}

fn finish_discovery(
	operation: &Operation,
	client: &Client,
	input: &mut HttpInput,
	runtime: &Handle,
	max_link_depth: usize,
	root: Resource,
	cache_staged: Option<CacheStaged>,
) -> Result<Discovery<HttpBody>> {
	let mut discovery = Discovery {
		files: Vec::new(),
		retrieval: RetrievalMetadata::None,
		unselected_bytes_transferred: 0,
		cache_staged,
	};
	if max_link_depth == 0 || !root.html {
		if !operation.matches_source_path(&root.path)? {
			discovery.unselected_bytes_transferred = root.prefix_bytes;
		}
		discovery.files.push((
			root.path,
			SourceFile {
				exact_size: root.exact_size,
				value: root.body,
			},
		));
		return Ok(discovery);
	}

	let scope = root.url.clone();
	let mut visited = HashSet::from([without_query(&input.url), without_query(&scope)]);
	let mut fetched_urls = HashSet::from([scope.clone()]);
	let mut listed_paths = HashSet::new();
	let mut pending = VecDeque::new();
	let mut next = Some((root, 0));
	let mut selected_count = 0;
	let mut selected_bytes = 0;
	while let Some((resource, depth)) = next {
		operation.check_deadline()?;
		// Keep the first breadth-first result for each output path, but inspect distinct pages for links.
		let first_at_path = listed_paths.insert(resource.path.as_path().as_str().to_owned());
		let selected = first_at_path && operation.matches_source_path(&resource.path)?;
		if selected {
			selected_count += 1;
			if let Some(limit) = operation.options.max_files
				&& selected_count > limit
			{
				return Err(Error::MaxFilesExceeded {
					limit,
					actual: selected_count,
				});
			}
		}

		let inspect = resource.html && depth < max_link_depth;
		let url = resource.url.clone();
		let (path, file, html, unselected_bytes) =
			collect_resource(operation, resource, selected, inspect, &mut selected_bytes)?;
		if first_at_path {
			discovery.files.push((path, file));
		}
		discovery.unselected_bytes_transferred = discovery
			.unselected_bytes_transferred
			.checked_add(unselected_bytes)
			.ok_or(Error::AccountingOverflow)?;

		if let Some(html) = html {
			for link in scoped_links(&html, &url, &scope, &mut visited)? {
				operation.check_deadline()?;
				pending.push_back((link, depth + 1));
			}
		}

		next = loop {
			let Some((url, depth)) = pending.pop_front() else {
				break None;
			};
			if fetched_urls.contains(&url) {
				continue;
			}
			let (response, _) = runtime.block_on(send(operation, client, input, None, &url, Some(&scope)))?;
			if matches!(response.status(), StatusCode::NOT_FOUND | StatusCode::GONE) {
				continue;
			}
			let resource = response_resource(operation, response, runtime, Some(&scope))?;
			if !fetched_urls.insert(resource.url.clone()) {
				discovery.unselected_bytes_transferred = discovery
					.unselected_bytes_transferred
					.checked_add(resource.prefix_bytes)
					.ok_or(Error::AccountingOverflow)?;
				continue;
			}
			break Some((resource, depth));
		};
	}
	Ok(discovery)
}

type CollectedResource = (ContentPath, SourceFile<HttpBody>, Option<Vec<u8>>, u64);

fn collect_resource(
	operation: &Operation,
	resource: Resource,
	selected: bool,
	inspect: bool,
	selected_bytes: &mut u64,
) -> Result<CollectedResource> {
	let Resource {
		path,
		exact_size,
		prefix_bytes,
		body,
		..
	} = resource;
	if !selected && !inspect {
		return Ok((
			path,
			SourceFile {
				exact_size,
				value: body,
			},
			None,
			prefix_bytes,
		));
	}

	let limit = operation.options.max_size;
	if selected && let Some(size) = exact_size {
		checked_size(*selected_bytes, size, limit)?;
	}
	let mut spool = selected.then(NamedTempFile::new).transpose()?;
	let mut html = inspect.then(Vec::new);
	let (mut reader, transferred) = into_reader(body)?;
	let mut size = 0;
	let mut buffer = [0; 32 * 1024];
	loop {
		operation.check_deadline()?;
		let count = match reader.read(&mut buffer) {
			Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
			result => result.map_err(read_error)?,
		};
		if count == 0 {
			break;
		}
		let bytes = &buffer[..count];
		size = checked_size(size, count as u64, None)?;
		if exact_size.is_some_and(|expected| size > expected) {
			return Err(Error::InconsistentSource(path.as_path().clone()));
		}
		if let Some(spool) = &mut spool {
			*selected_bytes = checked_size(*selected_bytes, count as u64, limit)?;
			spool.write_all(bytes)?;
		}
		if let Some(html) = &mut html {
			if html.len() + count > LINK_INSPECTION_LIMIT {
				return Err(Error::custom("HTML exceeds the 8 MiB link inspection limit"));
			}
			html.extend_from_slice(bytes);
		}
	}
	if exact_size.is_some_and(|expected| size != expected) {
		return Err(Error::InconsistentSource(path.as_path().clone()));
	}

	let body = if let Some(mut spool) = spool {
		spool.flush()?;
		HttpBody::Spooled {
			path: spool.into_temp_path(),
			transferred,
		}
	} else {
		HttpBody::Remote(Box::new(io::empty()))
	};
	let unselected_bytes = if transferred && !selected { size } else { 0 };
	Ok((
		path,
		SourceFile {
			exact_size: Some(size),
			value: body,
		},
		html,
		unselected_bytes,
	))
}

fn checked_size(current: u64, added: u64, limit: Option<u64>) -> Result<u64> {
	let actual = current.checked_add(added).ok_or(Error::AccountingOverflow)?;
	if let Some(limit) = limit
		&& actual > limit
	{
		return Err(Error::MaxSizeExceeded { limit, actual });
	}
	Ok(actual)
}

fn without_query(url: &Url) -> Url {
	let mut url = url.clone();
	url.set_query(None);
	url.set_fragment(None);
	url
}

fn base_path(root: &Url) -> &str {
	let path = root.path();
	if path.ends_with('/') {
		path
	} else {
		&path[..path.rfind('/').map_or(0, |index| index + 1)]
	}
}

fn in_scope(url: &Url, root: &Url) -> bool {
	is_web_url(url) && !has_credentials(url) && url.origin() == root.origin() && url.path().starts_with(base_path(root))
}

fn scoped_path(url: &Url, root: &Url, filename: &ContentPath) -> Result<ContentPath> {
	let relative = url.path().strip_prefix(base_path(root)).ok_or(Error::HttpRedirect)?;
	let Some((directory, _)) = relative.rsplit_once('/') else {
		return Ok(filename.clone());
	};
	let mut path = String::new();
	for segment in directory.split('/') {
		let decoded = decode_utf8(segment)
			.ok_or_else(|| Error::InvalidConfiguration("invalid encoding in HTTP content directory".into()))?;
		ContentPath::from_filename(&decoded)?;
		path.push_str(&decoded);
		path.push('/');
	}
	path.push_str(filename.as_path().as_str());
	ContentPath::from_slash_path(&path)
}

fn scoped_links(html: &[u8], page: &Url, root: &Url, visited: &mut HashSet<Url>) -> Result<Vec<Url>> {
	let html = String::from_utf8_lossy(html);
	let anchors =
		htmlr::select(html.as_ref(), ["a"]).map_err(|_| Error::custom("could not extract HTTP page links"))?;
	let mut links = Vec::new();
	for anchor in anchors {
		if let Some(attrs) = anchor.attrs
			&& let Some(href) = attrs.get("href")
			&& !href.trim().is_empty()
			&& !href.trim().starts_with('#')
			&& let Ok(mut url) = page.join(href.trim())
			&& url.query().is_none()
			&& in_scope(&url, root)
		{
			url.set_fragment(None);
			if visited.insert(url.clone()) {
				links.push(url);
			}
		}
	}
	Ok(links)
}

async fn send(
	operation: &Operation,
	client: &Client,
	input: &mut HttpInput,
	cache: Option<&CacheRecord>,
	start: &Url,
	scope: Option<&Url>,
) -> Result<(Response, bool)> {
	let mut url = start.clone();
	for hop in 0..=MAX_REDIRECTS {
		input.throttle.before_request(operation).await?;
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
		let response = request
			.send()
			.await
			.map_err(|error| transport_error(operation.deadline(), &error))?;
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
		if scope.is_some_and(|root| !in_scope(&next, root)) {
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
			let next = self
				.runtime
				.block_on(self.response.chunk())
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

/// Keeps the temporary path alive until its open file is dropped.
impl Read for SpoolReader {
	fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
		self.file.read(buffer)
	}
}

fn transport_error(deadline: Option<Instant>, error: &reqwest::Error) -> Error {
	if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
		Error::Timeout
	} else {
		Error::HttpTransport {
			timeout: error.is_timeout(),
		}
	}
}

fn web_kind(html: bool) -> ResourceKind {
	if html {
		ResourceKind::WebPage
	} else {
		ResourceKind::WebFile
	}
}

fn has_credentials(url: &Url) -> bool {
	!url.username().is_empty() || url.password().is_some()
}

// endregion: --- Support

// region:    --- Tests

#[cfg(test)]
mod tests {
	type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

	use super::*;
	use crate::{FetchWebParams, fetch_web};
	use std::io::{BufRead, BufReader};
	use std::net::TcpListener;
	use std::thread;

	#[test]
	fn test_fetch_web_max_link_depth_default_and_opt_out() {
		// -- Setup & Fixtures
		let params = FetchWebParams::new("https://example.com/docs/", "out");

		// -- Exec & Check
		assert_eq!(params.max_link_depth, 100);
		assert_eq!(params.with_max_link_depth(0).max_link_depth, 0);
	}

	#[test]
	fn test_fetch_web_scoped_links_filters_and_deduplicates() -> Result<()> {
		// -- Setup & Fixtures
		let root = Url::parse("https://example.com/docs/start.html")?;
		let html = br##"
			<a href="sub/start.html#top">First</a>
			<a href="sub/start.html">Duplicate</a>
			<a href="start.html">Cycle</a>
			<a href="../outside.html">Outside base</a>
			<a href="https://example.com:8443/docs/a.html">Outside origin</a>
			<a href="sub/start.html?print=1">Query variant</a>
			<a href="guide/">Directory</a>
		"##;
		let mut visited = HashSet::from([root.clone()]);

		// -- Exec
		let links = scoped_links(html, &root, &root, &mut visited)?;

		// -- Check
		assert_eq!(
			links,
			[
				Url::parse("https://example.com/docs/sub/start.html")?,
				Url::parse("https://example.com/docs/guide/")?,
			]
		);
		Ok(())
	}

	#[test]
	fn test_fetch_web_scoped_path_preserves_portable_directories() -> Result<()> {
		// -- Setup & Fixtures
		let root = Url::parse("https://example.com/docs/")?;
		let child = root.join("some%20dir/nested/")?;
		let unsafe_child = root.join("some%2Fdir/nested/")?;
		let name = filename(None, &child, true, None)?;

		// -- Exec & Check
		assert_eq!(
			scoped_path(&child, &root, &name)?.as_path().as_str(),
			"some dir/nested/index.html"
		);
		assert!(scoped_path(&unsafe_child, &root, &name).is_err());
		Ok(())
	}

	#[tokio::test]
	async fn test_fetch_web_skips_missing_links_but_not_missing_start() -> Result<()> {
		// -- Setup & Fixtures
		let listener = TcpListener::bind("127.0.0.1:0")?;
		listener.set_nonblocking(true)?;
		let base = format!("http://{}", listener.local_addr()?);
		let output = tempfile::tempdir()?;
		let missing_output = tempfile::tempdir()?;
		let dest = output.path().to_str().ok_or("Should be a UTF-8 destination path")?;
		let missing_dest = missing_output.path().to_str().ok_or("Should be a UTF-8 destination path")?;
		let server = thread::spawn(move || {
			serve_fixture(
				listener,
				&[
					(
						"/docs/",
						"200 OK",
						"",
						r#"<a href="missing.html">Missing</a><a href="gone.html">Gone</a><a href="available.html">Available</a>"#,
					),
					("/docs/missing.html", "404 Not Found", "", ""),
					("/docs/gone.html", "410 Gone", "", ""),
					(
						"/docs/available.html",
						"200 OK",
						"",
						"<p><strong>Available</strong></p>",
					),
					("/docs/missing.html", "404 Not Found", "", ""),
				],
			)
		});

		// -- Exec
		let result = fetch_web(
			FetchWebParams::new(format!("{base}/docs/"), dest)
				.with_html_to_md(true)
				.with_include(["available.md"]),
		)
		.await?;
		let missing = fetch_web(FetchWebParams::new(format!("{base}/docs/missing.html"), missing_dest)).await;

		// -- Check
		assert!(result.has_changes());
		let dest = simple_fs::SPath::from(dest);
		assert_eq!(
			std::fs::read_to_string(dest.join("available.md").as_str())?.trim(),
			"**Available**"
		);
		assert!(!dest.join("available.html").as_std_path().exists());
		assert!(matches!(missing, Err(Error::HttpStatus(404))));
		server
			.join()
			.map_err(|_| "Should finish the HTTP fixture without panicking")??;
		Ok(())
	}

	#[tokio::test]
	async fn test_fetch_web_keeps_first_index_and_walks_distinct_pages() -> Result<()> {
		// -- Setup & Fixtures
		let listener = TcpListener::bind("127.0.0.1:0")?;
		listener.set_nonblocking(true)?;
		let base = format!("http://{}", listener.local_addr()?);
		let output = tempfile::tempdir()?;
		let dest = output.path().to_str().ok_or("Should be a UTF-8 destination path")?;
		let root = r#"<a href="alias.html">Alias</a><a href="index.html">Explicit index</a>"#;
		let leaf = "<p>Available</p>";
		let server = thread::spawn(move || {
			serve_fixture(
				listener,
				&[
					("/docs/", "200 OK", "", root),
					("/docs/alias.html", "302 Found", "Location: /docs/\r\n", ""),
					("/docs/", "200 OK", "", r#"<a href="unexpected.html">Unexpected</a>"#),
					(
						"/docs/index.html",
						"200 OK",
						"",
						r#"<a href="available.html">Available</a>"#,
					),
					("/docs/available.html", "200 OK", "", leaf),
				],
			)
		});

		// -- Exec
		fetch_web(FetchWebParams::new(format!("{base}/docs/"), dest)).await?;

		// -- Check
		let dest = simple_fs::SPath::from(dest);
		assert_eq!(std::fs::read_to_string(dest.join("index.html").as_str())?, root);
		assert_eq!(std::fs::read_to_string(dest.join("available.html").as_str())?, leaf);
		server
			.join()
			.map_err(|_| "Should finish the HTTP fixture without panicking")??;
		Ok(())
	}

	#[tokio::test]
	async fn test_fetch_web_distinct_urls_preserve_ownership_and_cache() -> Result<()> {
		// -- Setup & Fixtures
		let listener = TcpListener::bind("127.0.0.1:0")?;
		listener.set_nonblocking(true)?;
		let base = format!("http://{}", listener.local_addr()?);
		let output = tempfile::tempdir()?;
		let dest = simple_fs::SPath::from_std_path(output.path())?;
		let server = thread::spawn(move || {
			serve_fixture(
				listener,
				&[
					("/a.html", "200 OK", "ETag: \"a-v1\"\r\n", "<p>A</p>"),
					("/b.html", "200 OK", "", "<p>B</p>"),
					("/a.html", "304 Not Modified", "ETag: \"a-v1\"\r\n", ""),
				],
			)
		});
		let a = FetchWebParams::new(format!("{base}/a.html"), dest.clone()).with_max_link_depth(0);
		let b = FetchWebParams::new(format!("{base}/b.html"), dest.clone()).with_max_link_depth(0);

		// -- Exec
		let first = fetch_web(a.clone()).await?;
		let second = fetch_web(b).await?;
		let repeated = fetch_web(a).await?;

		// -- Check
		assert_eq!(first.stats.added, 1);
		assert_eq!(second.stats.added, 1);
		assert_eq!(repeated.stats.unchanged, 1);
		assert_eq!(repeated.stats.bytes_transferred, 0);
		assert_eq!(std::fs::read(dest.join("a.html").as_std_path())?, b"<p>A</p>");
		assert_eq!(std::fs::read(dest.join("b.html").as_std_path())?, b"<p>B</p>");
		server
			.join()
			.map_err(|_| "Should finish the HTTP fixture without panicking")??;
		Ok(())
	}

	// -- Test Support

	fn serve_fixture(listener: TcpListener, routes: &[(&str, &str, &str, &str)]) -> io::Result<()> {
		let timeout = Duration::from_secs(10);
		let deadline = Instant::now() + timeout;
		for &(path, status, headers, body) in routes {
			let mut stream = loop {
				match listener.accept() {
					Ok((stream, _)) => break stream,
					Err(error) if error.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline => {
						thread::sleep(Duration::from_millis(5));
					}
					Err(error) => return Err(error),
				}
			};
			stream.set_read_timeout(Some(timeout))?;
			stream.set_write_timeout(Some(timeout))?;
			let mut request = BufReader::new(&mut stream).lines();
			let line = request
				.next()
				.transpose()?
				.ok_or_else(|| io::Error::other("Missing request line"))?;
			assert_eq!(line.split_ascii_whitespace().nth(1), Some(path));
			for line in request {
				if line?.is_empty() {
					break;
				}
			}
			write!(
				stream,
				"HTTP/1.1 {status}\r\n{headers}Content-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
				body.len()
			)?;
		}
		Ok(())
	}
}

// endregion: --- Tests
