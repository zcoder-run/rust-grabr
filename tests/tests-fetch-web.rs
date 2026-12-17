#[path = "_test_support/mod.rs"]
mod test_support;

use grabr::{ConflictReason, Error, FetchWebParams, FileStatus, ResourceKind, WebStrategy, fetch_web};
use simple_fs::{SPath, ensure_dir};
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use tokio::runtime::{Builder, Runtime};

type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

#[test]
fn test_fetch_web_classifies_and_preserves_payloads() -> Result<()> {
	// -- Setup & Fixtures
	let (_temp, runtime, root) = fixture("test_fetch_web_classifies_and_preserves_payloads")?;
	let cases: &[(&str, &str, &[u8], ResourceKind, &str)] = &[
		(
			"/docs/",
			"Content-Type: text/html\r\n",
			b"<p> untouched </p>",
			ResourceKind::WebPage,
			"index.html",
		),
		(
			"/about",
			"",
			b" \n<!DOCTYPE html><p>About</p>",
			ResourceKind::WebPage,
			"about.html",
		),
		(
			"/head",
			"Content-Type: application/octet-stream\r\n",
			b"<head><title>Title</title></head>",
			ResourceKind::WebPage,
			"head.html",
		),
		(
			"/empty",
			"",
			b"<head><title> </title></head>",
			ResourceKind::WebFile,
			"empty",
		),
		(
			"/plain",
			"",
			b"<title>Not a document</title>",
			ResourceKind::WebFile,
			"plain",
		),
		(
			"/data.json",
			"Content-Type: application/json\r\n",
			b"<html>not HTML",
			ResourceKind::WebFile,
			"data.json",
		),
		(
			"/report.pdf",
			"Content-Type: application/pdf\r\n",
			b"%PDF-\x00\xff",
			ResourceKind::WebFile,
			"report.pdf",
		),
		("/", "", b"\x00\xff", ResourceKind::WebFile, "download"),
		(
			"/link",
			"Content-Disposition: attachment; filename=\"old.pdf\"; filename*=UTF-8''report%20one.pdf\r\n",
			b"\xff",
			ResourceKind::WebFile,
			"report one.pdf",
		),
		(
			"/safe.txt",
			"Content-Disposition: attachment; filename=\"..\\outside.txt\"\r\n",
			b"safe",
			ResourceKind::WebFile,
			"safe.txt",
		),
		("/%2e%2e%2foutside", "", b"safe", ResourceKind::WebFile, "download"),
	];

	// -- Exec & Check
	for (index, &(path, headers, bytes, kind, name)) in cases.iter().enumerate() {
		let dest = root.join(index.to_string());
		let (addr, worker) = server(vec![reply(headers, bytes)])?;
		let result = runtime.block_on(fetch_web(
			FetchWebParams::new(format!("http://{addr}{path}"), dest.clone()),
			None,
		))?;
		let requests = finish(worker)?;
		assert_eq!(requests.len(), 1);
		assert_eq!(result.kind, kind, "{path}");
		assert_eq!(result.files[0].path.as_str(), name);
		assert_eq!(result.stats.bytes_transferred, bytes.len() as u64);
		assert_eq!(fs::read(dest.join(name).as_std_path())?, bytes);
	}
	Ok(())
}

#[test]
fn test_fetch_web_redirects_and_verifies_conditional_reuse() -> Result<()> {
	// -- Setup & Fixtures
	let (_temp, runtime, root) = fixture("test_fetch_web_redirects_and_verifies_conditional_reuse")?;
	let dest = root.join("content");
	let state = root.join("state");
	let redirect = b"HTTP/1.1 302 Found\r\nLocation: /artifact.txt?private=final-secret\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec();
	let not_modified = b"HTTP/1.1 304 Not Modified\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n".to_vec();
	let fresh = reply("Content-Type: text/plain\r\nETag: \"v1\"\r\n", b"original");
	let (addr, worker) = server(vec![
		redirect.clone(),
		fresh.clone(),
		redirect.clone(),
		not_modified.clone(),
		redirect.clone(),
		not_modified.clone(),
		redirect.clone(),
		not_modified.clone(),
		redirect.clone(),
		not_modified,
		redirect,
		fresh,
	])?;
	let params = FetchWebParams::new(
		format!("http://user:password@{addr}/start?token=original-secret"),
		dest.clone(),
	)
	.with_state_dir(state.clone());
	let installed = dest.join("artifact.txt");

	// -- Exec
	let first = runtime.block_on(fetch_web(params.clone(), None))?;
	let unchanged = runtime.block_on(fetch_web(params.clone(), None))?;
	fs::remove_file(installed.as_std_path())?;
	let restored = runtime.block_on(fetch_web(params.clone(), None))?;
	fs::write(installed.as_std_path(), b"modified")?;
	let conflict = runtime.block_on(fetch_web(params.clone(), None))?;
	let (state_dir, cache_dir) = test_support::storage_dirs(&state)?;
	let (cache_record, cache_body) = test_support::http_cache_entry(&cache_dir)?;
	let body = fs::read(cache_body.as_std_path())
		.map_err(|error| format!("Could not read HTTP cache body {cache_body}: {error}"))?;
	assert_eq!(body, b"original");
	fs::write(cache_body.as_std_path(), b"tampered")
		.map_err(|error| format!("Could not tamper HTTP cache body {cache_body}: {error}"))?;
	let fallback = runtime.block_on(fetch_web(params, None))?;
	let requests = finish(worker)?;

	// -- Check
	assert_eq!(first.files[0].status, FileStatus::Added);
	assert_eq!(first.stats.bytes_transferred, 8);
	assert_eq!(first.source, format!("http://{addr}/start"));
	assert_eq!(unchanged.files[0].status, FileStatus::Unchanged);
	assert_eq!(restored.files[0].status, FileStatus::Added);
	assert_eq!(conflict.files[0].status, FileStatus::Conflict);
	for result in [unchanged, restored, conflict] {
		assert_eq!(result.stats.bytes_transferred, 0);
	}
	assert_eq!(fallback.stats.bytes_transferred, 8);
	assert_eq!(fallback.files[0].status, FileStatus::Conflict);
	assert_eq!(fs::read(installed.as_std_path())?, b"modified");
	for (index, request) in requests.iter().enumerate() {
		let request = request.to_ascii_lowercase();
		assert_eq!(
			request.contains("if-none-match: \"v1\""),
			matches!(index, 3 | 5 | 7 | 9)
		);
	}
	let manifest = simple_fs::read_to_string(state_dir.join("manifest.json"))?;
	let cache = simple_fs::read_to_string(cache_record.as_std_path())?;
	for secret in ["password", "original-secret", "final-secret", "private="] {
		assert!(!manifest.contains(secret));
		assert!(!cache.contains(secret));
	}
	Ok(())
}

#[test]
fn test_fetch_web_enforces_limits_and_preserves_content_on_failure() -> Result<()> {
	// -- Setup & Fixtures
	let (_temp, runtime, root) = fixture("test_fetch_web_enforces_limits_and_preserves_content_on_failure")?;
	let dest = root.join("content");
	let (addr, worker) = server(vec![
		reply("Content-Type: text/plain\r\n", b"original"),
		reply("Content-Type: text/plain\r\n", b"too large"),
		b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\nstreamed".to_vec(),
		b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 20\r\nConnection: close\r\n\r\nshort".to_vec(),
		b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
		b"HTTP/1.1 206 Partial Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
		reply("Content-Type: text/plain\r\n", b"excluded"),
	])?;
	let params = FetchWebParams::new(format!("http://{addr}/file.txt?token=secret"), dest.clone()).with_prune(true);
	let first = runtime.block_on(fetch_web(params.clone(), None))?;

	// -- Exec & Check
	assert_eq!(first.stats.added, 1);
	for _ in 0..2 {
		let result = runtime.block_on(fetch_web(params.clone().with_max_size(2), None));
		assert!(matches!(result, Err(Error::MaxSizeExceeded { .. })));
	}
	assert!(matches!(
		runtime.block_on(fetch_web(params.clone(), None)),
		Err(Error::HttpTransport { .. })
	));
	assert!(matches!(
		runtime.block_on(fetch_web(params.clone(), None)),
		Err(Error::HttpStatus(404))
	));
	assert!(matches!(
		runtime.block_on(fetch_web(params.clone(), None)),
		Err(Error::InvalidHttpResponse)
	));
	let filtered = runtime.block_on(fetch_web(
		params.with_exclude(["*.txt"]).with_max_files(0).with_max_size(0),
		None,
	))?;
	assert!(filtered.files.is_empty());
	assert_eq!(filtered.stats.bytes_transferred, 0);
	assert_eq!(fs::read(dest.join("file.txt").as_std_path())?, b"original");
	finish(worker)?;
	Ok(())
}

#[test]
fn test_fetch_web_distinguishes_git_strategy_and_bounds_redirects() -> Result<()> {
	// -- Setup & Fixtures
	let (_temp, runtime, root) = fixture("test_fetch_web_distinguishes_git_strategy_and_bounds_redirects")?;
	let repeated =
		b"HTTP/1.1 302 Found\r\nLocation: /repo.git\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec();
	let mut responses = vec![reply("Content-Type: text/plain\r\n", b"ordinary")];
	responses.extend(vec![repeated; 9]);
	let (addr, worker) = server(responses)?;
	let params = FetchWebParams::new(format!("http://{addr}/repo.git"), root.join("content"));
	let mut auto = params.clone();
	auto.url.push_str("?test=git");

	// -- Exec & Check
	assert!(matches!(
		runtime.block_on(fetch_web(auto, None)),
		Err(Error::InvalidConfiguration(message))
			if message == "Git repository URLs do not support user information or query parameters"
	));
	let http = params.with_strategy(WebStrategy::Http);
	assert_eq!(
		runtime.block_on(fetch_web(http.clone(), None))?.kind,
		ResourceKind::WebFile
	);
	assert!(matches!(
		runtime.block_on(fetch_web(http, None)),
		Err(Error::HttpRedirect)
	));
	assert_eq!(finish(worker)?.len(), 10);
	Ok(())
}

#[test]
fn test_fetch_web_adopts_and_reserves_paths_for_a_different_requested_url() -> Result<()> {
	// -- Setup & Fixtures
	let (_temp, runtime, root) = fixture("test_fetch_web_adopts_and_reserves_paths_for_a_different_requested_url")?;
	let dest = root.join("content");
	ensure_dir(&dest)?;
	fs::write(dest.join("data.txt").as_std_path(), b"same")?;
	let (addr, worker) = server(vec![reply("Content-Type: text/plain\r\n", b"same"); 3])?;
	let params = FetchWebParams::new(format!("http://{addr}/data.txt?item=1"), dest.clone());

	// -- Exec
	let unmanaged = runtime.block_on(fetch_web(params.clone(), None))?;
	let adopted = runtime.block_on(fetch_web(params.with_adopt_existing(true), None))?;
	let reserved = runtime.block_on(fetch_web(
		FetchWebParams::new(format!("http://{addr}/data.txt?item=2"), dest.clone()).with_prune(true),
		None,
	))?;

	// -- Check
	assert_eq!(unmanaged.files[0].status, FileStatus::Conflict);
	assert_eq!(adopted.files[0].status, FileStatus::Adopted);
	assert_eq!(reserved.files.len(), 1);
	assert_eq!(reserved.files[0].status, FileStatus::Conflict);
	assert_eq!(reserved.files[0].conflict, Some(ConflictReason::OwnedByAnotherSource));
	assert_eq!(reserved.stats.removed, 0);
	assert_eq!(fs::read(dest.join("data.txt").as_std_path())?, b"same");
	finish(worker)?;
	Ok(())
}

#[test]
fn test_fetch_web_deadline_interrupts_a_stalled_body() -> Result<()> {
	// -- Setup & Fixtures
	let (_temp, runtime, root) = fixture("test_fetch_web_deadline_interrupts_a_stalled_body")?;
	let listener = TcpListener::bind("127.0.0.1:0")?;
	listener.set_nonblocking(true)?;
	let addr = listener.local_addr()?;
	let (release, wait) = std::sync::mpsc::channel::<()>();
	let worker = thread::spawn(move || -> io::Result<()> {
		let mut stream = accept(&listener)?;
		read_request(&stream)?;
		stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 4\r\n\r\n")?;
		let _ = wait.recv_timeout(Duration::from_secs(5));
		Ok(())
	});
	let dest = root.join("content");

	// -- Exec
	let result = runtime.block_on(fetch_web(
		FetchWebParams::new(format!("http://{addr}/file"), dest.clone()).with_timeout(Duration::from_millis(750)),
		None,
	));
	drop(release);

	// -- Check
	worker.join().map_err(|_| "HTTP fixture panicked")??;
	assert!(matches!(result, Err(Error::Timeout)));
	assert!(!dest.join("file").exists());
	Ok(())
}

// region:    --- Test Support

fn fixture(name: &str) -> Result<(TempDir, Runtime, SPath)> {
	let (temp, root) = test_support::temp_dir(name)?;
	Ok((temp, Builder::new_current_thread().enable_all().build()?, root))
}

fn reply(headers: &str, bytes: &[u8]) -> Vec<u8> {
	let length = bytes.len();
	let mut response =
		format!("HTTP/1.1 200 OK\r\n{headers}Content-Length: {length}\r\nConnection: close\r\n\r\n").into_bytes();
	response.extend_from_slice(bytes);
	response
}

type Server = JoinHandle<io::Result<Vec<String>>>;

fn server(responses: Vec<Vec<u8>>) -> Result<(SocketAddr, Server)> {
	let listener = TcpListener::bind("127.0.0.1:0")?;
	listener.set_nonblocking(true)?;
	let addr = listener.local_addr()?;
	let worker = thread::spawn(move || {
		let mut requests = Vec::new();
		for response in responses {
			let mut stream = accept(&listener)?;
			requests.push(read_request(&stream)?);
			stream.write_all(&response)?;
		}
		Ok(requests)
	});
	Ok((addr, worker))
}

fn accept(listener: &TcpListener) -> io::Result<TcpStream> {
	let start = Instant::now();
	loop {
		match listener.accept() {
			Ok((stream, _)) => {
				stream.set_nonblocking(false)?;
				stream.set_read_timeout(Some(Duration::from_secs(5)))?;
				stream.set_write_timeout(Some(Duration::from_secs(5)))?;
				return Ok(stream);
			}
			Err(error) if error.kind() == io::ErrorKind::WouldBlock && start.elapsed() < Duration::from_secs(5) => {
				thread::sleep(Duration::from_millis(5));
			}
			Err(error) => return Err(error),
		}
	}
}

fn read_request(stream: &TcpStream) -> io::Result<String> {
	let mut request = String::new();
	let mut reader = BufReader::new(stream);
	loop {
		let count = reader.read_line(&mut request)?;
		if request.ends_with("\r\n\r\n") {
			return Ok(request);
		}
		if count == 0 {
			return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
		}
	}
}

fn finish(worker: Server) -> Result<Vec<String>> {
	Ok(worker.join().map_err(|_| "HTTP fixture panicked")??)
}

// endregion: --- Test Support
