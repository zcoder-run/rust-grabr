#[path = "_test_support/mod.rs"]
mod test_support;

use grabr::{
	ConflictReason, Error, Event, EventError, FetchLocalParams, FetchOptions, FetchOutcome, FetchWebParams, FileStatus,
	GrabrRx, GrabrTx, ResourceKind, WebStrategy, fetch_local, fetch_web, new_channel,
};
use simple_fs::SPath;
use std::collections::HashSet;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use tempfile::TempDir;
use tokio::runtime::{Builder as RuntimeBuilder, Runtime};

type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

#[test]
fn test_cross_source_sync_contract() -> Result<()> {
	// -- Exec & Check
	for kind in [ResourceKind::LocalDir, ResourceKind::WebFile, ResourceKind::GitRepo] {
		let Some(fixture) = Fixture::create(kind)? else {
			continue;
		};
		check_contract(&fixture).map_err(|error| format!("{kind:?}: {error}"))?;
	}
	Ok(())
}

#[test]
fn test_cross_source_http_cache_is_disposable_and_redacted() -> Result<()> {
	// -- Setup & Fixtures
	let fixture = Fixture::create(ResourceKind::WebFile)?.ok_or("Should have an HTTP fixture")?;
	fixture.set_source(Some(("item.txt", b"old")))?;
	let state = fixture.source.new_sibling("custom-state");
	let options = FetchOptions::default().with_state_dir(state.clone());
	let first = fixture.fetch(options.clone())?;
	let (state_dir, cache_dir) = test_support::storage_dirs(&state)?;
	let (cache_record, cache_body) = test_support::http_cache_entry(&cache_dir)?;

	// -- Exec
	let cached = fixture.fetch(options.clone())?;
	fs::remove_file(cache_body.as_std_path())
		.map_err(|error| format!("Could not remove HTTP cache body {cache_body}: {error}"))?;
	fs::write(fixture.destination.join("item.txt").as_std_path(), b"own")?;
	let uncached = fixture.fetch(options)?;

	// -- Check
	assert_eq!(cached.stats.bytes_transferred, 0);
	assert_eq!(uncached.stats.bytes_transferred, 3);
	assert_eq!(uncached.stats.conflicts, 1);
	assert_eq!(fs::read(fixture.destination.join("item.txt").as_std_path())?, b"own");
	assert!(!first.source.contains("fixture-secret"));
	for path in [state_dir.join("manifest.json"), cache_record] {
		assert!(!simple_fs::read_to_string(path)?.contains("fixture-secret"));
	}
	Ok(())
}

#[test]
fn test_cross_source_web_strategy_override() -> Result<()> {
	// -- Setup & Fixtures
	let Some(fixture) = Fixture::create(ResourceKind::GitRepo)? else {
		return Ok(());
	};
	fixture.set_source(Some(("item.txt", b"git content")))?;
	let url = fixture.url.as_deref().ok_or("Should have a Git URL")?;
	let http = fixture.destination.new_sibling("forced-http");
	let git = fixture.destination.new_sibling("forced-git");

	// -- Exec
	let page = fixture.runtime.block_on(fetch_web(
		FetchWebParams::new(url, http).with_strategy(WebStrategy::Http),
		None,
	))?;
	let repository = fixture.runtime.block_on(fetch_web(
		FetchWebParams::new(url, git).with_strategy(WebStrategy::Git),
		None,
	))?;

	// -- Check
	assert_eq!(page.kind, ResourceKind::WebFile);
	assert_eq!(
		fs::read(page.dest_dir.join("project.git").as_std_path())?,
		b"ordinary HTTP"
	);
	assert_eq!(repository.kind, ResourceKind::GitRepo);
	assert_eq!(
		fs::read(repository.dest_dir.join("item.txt").as_std_path())?,
		b"git content"
	);
	assert_eq!(repository.stats.bytes_transferred, 11);
	Ok(())
}

#[test]
fn test_cross_source_fetch_lifecycle() -> Result<()> {
	// -- Exec & Check
	for kind in [ResourceKind::LocalDir, ResourceKind::WebFile, ResourceKind::GitRepo] {
		let Some(fixture) = Fixture::create(kind)? else {
			continue;
		};
		fixture.set_source(Some(("item.txt", b"original")))?;
		let (tx, rx) = new_channel()?;
		let options = FetchOptions::default();

		let first = fixture.fetch_with_events(options.clone(), Some(tx.clone()))?;
		assert_eq!(first.stats.added, 1);
		let first_id = check_fetch_events(&rx, Some(&first))?;
		assert!(rx.try_recv()?.is_none());

		let installed = fixture.destination.join("item.txt");
		fs::write(installed.as_std_path(), b"local edit")?;
		fixture.set_source(Some(("item.txt", b"upstream edit")))?;
		let conflict = fixture.fetch_with_events(options.clone(), Some(tx.clone()))?;
		assert!(conflict.has_conflicts());
		let conflict_id = check_fetch_events(&rx, Some(&conflict))?;

		let limited = fixture.fetch_with_events(options.clone().with_max_files(0), Some(tx.clone()));
		assert!(matches!(limited, Err(Error::MaxFilesExceeded { limit: 0, actual: 1 })));
		let limited_id = check_fetch_events(&rx, None)?;

		let invalid = fixture.fetch_with_events(options.with_concurrency(0), Some(tx));
		assert!(matches!(invalid, Err(Error::InvalidConfiguration(_))));
		let invalid_id = check_fetch_events(&rx, None)?;
		assert_eq!(HashSet::from([first_id, conflict_id, limited_id, invalid_id]).len(), 4);
		assert!(matches!(rx.try_recv(), Err(EventError::ChannelClosed)));
		assert_eq!(fs::read(installed.as_std_path())?, b"local edit");
	}
	Ok(())
}

#[test]
fn test_cross_source_fetch_entries_follow_report_order() -> Result<()> {
	// -- Setup & Fixtures
	let fixture = Fixture::create(ResourceKind::LocalDir)?.ok_or("Should have a local fixture")?;
	fixture.set_source(Some(("a.txt", b"old")))?;
	fixture.fetch(FetchOptions::default())?;
	fixture.set_source(Some(("z.txt", b"new")))?;
	let (tx, rx) = new_channel()?;

	// -- Exec
	let report = fixture.fetch_with_events(FetchOptions::default().with_prune(true), Some(tx))?;

	// -- Check
	assert_eq!(report.stats.removed, 1);
	assert_eq!(report.stats.added, 1);
	assert_eq!(report.files[0].path.as_str(), "a.txt");
	assert_eq!(report.files[1].path.as_str(), "z.txt");
	assert!(!report.dest_dir.join("a.txt").exists());
	check_fetch_events(&rx, Some(&report))?;
	assert!(matches!(rx.try_recv(), Err(EventError::ChannelClosed)));
	Ok(())
}

#[test]
fn test_cross_source_fetch_concurrent_invocation_ids() -> Result<()> {
	// -- Setup & Fixtures
	let fixture = Fixture::create(ResourceKind::LocalDir)?.ok_or("Should have a local fixture")?;
	fixture.set_source(Some(("item.txt", b"content")))?;
	let (tx, rx) = new_channel()?;
	let first = FetchLocalParams::new(fixture.source.clone(), fixture.destination.clone());
	let second = FetchLocalParams::new(fixture.source.clone(), fixture.destination.new_sibling("other"));

	// -- Exec
	let (first, second) = fixture
		.runtime
		.block_on(async { tokio::join!(fetch_local(first, Some(tx.clone())), fetch_local(second, Some(tx))) });

	// -- Check
	assert_eq!(first?.stats.added, 1);
	assert_eq!(second?.stats.added, 1);
	let mut started = HashSet::new();
	let mut entries = HashSet::new();
	let mut completed = HashSet::new();
	for _ in 0..6 {
		let event = rx.try_recv()?.ok_or("Should have a buffered lifecycle event")?;
		let id = event.invocation_id();
		match event {
			Event::FetchStarted { .. } => assert!(started.insert(id)),
			Event::Entry { entry, .. } => {
				assert!(started.contains(&id));
				assert!(!completed.contains(&id));
				assert!(entries.insert(id));
				assert_eq!(entry.file.path.as_str(), "item.txt");
			}
			Event::FetchCompleted { .. } => {
				assert!(entries.contains(&id));
				assert!(completed.insert(id));
			}
			unexpected => return Err(format!("Unexpected lifecycle event: {unexpected:?}").into()),
		}
	}
	assert_eq!(started.len(), 2);
	assert_eq!(started, completed);
	assert!(matches!(rx.try_recv(), Err(EventError::ChannelClosed)));
	Ok(())
}

#[test]
fn test_cross_source_fetch_lifecycle_delivery_is_best_effort() -> Result<()> {
	// -- Setup & Fixtures
	let fixture = Fixture::create(ResourceKind::LocalDir)?.ok_or("Should have a local fixture")?;
	let (tx, rx) = new_channel()?;
	let options = FetchOptions::default();
	fixture.set_source(Some(("item.txt", b"original")))?;
	let seed = FetchLocalParams::new(fixture.source.clone(), fixture.destination.new_sibling("seed"));
	fixture.runtime.block_on(fetch_local(seed, Some(tx.clone())))?;
	let buffered = rx.try_recv()?.ok_or("Should have a started event to fill the queue")?;
	assert!(matches!(buffered, Event::FetchStarted { .. }));
	assert!(matches!(rx.try_recv()?, Some(Event::Entry { .. })));
	assert!(matches!(rx.try_recv()?, Some(Event::FetchCompleted { .. })));
	assert!(rx.try_recv()?.is_none());
	let mut buffered_count = 0;
	while tx.try_send(buffered.clone())?.is_none() {
		buffered_count += 1;
	}

	// -- Exec & Check
	let saturated = fixture.fetch_with_events(options.clone(), Some(tx.clone()))?;
	assert_eq!(saturated.stats.added, 1);
	let installed = fixture.destination.join("item.txt");
	assert_eq!(fs::read(installed.as_std_path())?, b"original");
	for _ in 0..buffered_count {
		let event = rx.try_recv()?.ok_or("Should preserve every buffered event")?;
		assert!(matches!(event, Event::FetchStarted { .. }));
		assert_eq!(event.invocation_id(), buffered.invocation_id());
	}
	assert!(rx.try_recv()?.is_none());

	drop(rx);
	fixture.set_source(Some(("item.txt", b"updated")))?;
	let disconnected = fixture.fetch_with_events(options.clone(), Some(tx))?;
	assert_eq!(disconnected.stats.updated, 1);
	assert_eq!(fs::read(installed.as_std_path())?, b"updated");
	assert_eq!(fixture.fetch(options)?.stats.unchanged, 1);
	Ok(())
}

// region:    --- Test Support

fn check_fetch_events(rx: &GrabrRx, report: Option<&FetchOutcome>) -> Result<grabr::InvocationId> {
	let started = rx.try_recv()?.ok_or("Should receive a started event")?;
	assert!(matches!(started, Event::FetchStarted { .. }));
	let id = started.invocation_id();
	if let Some(report) = report {
		for file in &report.files {
			let event = rx.try_recv()?.ok_or("Should receive an entry event")?;
			let Event::Entry { invocation_id, entry } = event else {
				return Err(format!("Expected an entry event, got {event:?}").into());
			};
			assert_eq!(invocation_id, id);
			assert_eq!(entry.source, report.source);
			assert!(!entry.source.contains("fixture-secret"));
			assert_eq!(entry.dest_dir, report.dest_dir);
			assert_eq!(entry.dest_path(), report.dest_dir.join(file.path.as_str()));
			assert_eq!(entry.file.path, file.path);
			assert_eq!(entry.file.size, file.size);
			assert_eq!(entry.file.status, file.status);
			assert_eq!(entry.file.conflict, file.conflict);
		}
	}
	let terminal = rx.try_recv()?.ok_or("Should receive a terminal event")?;
	assert!(matches!(
		(report.is_some(), &terminal),
		(true, Event::FetchCompleted { .. }) | (false, Event::FetchFailed { .. })
	));
	assert_eq!(terminal.invocation_id(), id);
	Ok(id)
}

fn check_contract(fixture: &Fixture) -> Result<()> {
	// -- Setup & Fixtures
	let defaults = FetchOptions::default();
	let item = fixture.destination.join("item.txt");
	let next = fixture.destination.join("next.txt");
	fs::create_dir(fixture.destination.as_std_path())?;
	fixture.set_source(Some(("item.txt", b"old")))?;

	// -- Exec & Check
	fs::write(item.as_std_path(), b"own")?;
	let differing = fixture.fetch(defaults.clone().with_adopt_existing(true))?;
	assert_eq!(differing.files[0].conflict, Some(ConflictReason::UnmanagedDestination));
	assert_eq!(fs::read(item.as_std_path())?, b"own");
	fs::write(item.as_std_path(), b"old")?;
	let identical = fixture.fetch(defaults.clone())?;
	assert_eq!(identical.files[0].conflict, Some(ConflictReason::UnmanagedDestination));
	assert!(identical.has_conflicts());
	assert!(!identical.has_changes());

	let adopted = fixture.fetch(defaults.clone().with_adopt_existing(true))?;
	assert_eq!(adopted.kind, fixture.kind);
	assert_eq!(adopted.stats.adopted, 1);
	assert!(!adopted.has_changes());
	assert_eq!(fixture.fetch(defaults.clone())?.stats.unchanged, 1);

	assert!(matches!(
		fixture.fetch(defaults.clone().with_max_size(2)),
		Err(Error::MaxSizeExceeded { limit: 2, actual: 3 })
	));
	assert!(matches!(
		fixture.fetch(defaults.clone().with_max_files(0)),
		Err(Error::MaxFilesExceeded { limit: 0, actual: 1 })
	));
	assert!(matches!(
		fixture.fetch(defaults.clone().with_timeout(Duration::ZERO)),
		Err(Error::Timeout)
	));

	fs::write(item.as_std_path(), b"own")?;
	fixture.set_source(Some(("item.txt", b"new")))?;
	let edited = fixture.fetch(defaults.clone())?;
	assert_eq!(edited.files[0].conflict, Some(ConflictReason::LocallyModified));
	assert_eq!(fs::read(item.as_std_path())?, b"own");
	fs::write(item.as_std_path(), b"new")?;
	assert_eq!(fixture.fetch(defaults.clone())?.stats.unchanged, 1);
	fixture.set_source(Some(("item.txt", b"tip")))?;
	assert_eq!(fixture.fetch(defaults.clone())?.stats.updated, 1);
	fs::remove_file(item.as_std_path())?;
	assert_eq!(fixture.fetch(defaults.clone())?.stats.added, 1);
	assert_eq!(fs::read(item.as_std_path())?, b"tip");

	if fixture.kind == ResourceKind::WebFile {
		fixture.set_source(None)?;
		assert!(matches!(
			fixture.fetch(defaults.clone().with_prune(true)),
			Err(Error::HttpStatus(503))
		));
		assert_eq!(fs::read(item.as_std_path())?, b"tip");
	}

	fixture.set_source(Some(("next.txt", b"next")))?;
	let empty = fixture.fetch(defaults.clone().with_include(["absent.txt"]).with_prune(true))?;
	assert!(empty.files.is_empty());
	let filtered = fixture.fetch(defaults.clone().with_include(["next.txt"]).with_prune(true))?;
	assert_eq!(filtered.stats.added, 1);
	assert_eq!(fs::read(item.as_std_path())?, b"tip");
	let retained = fixture.fetch(defaults.clone())?;
	let statuses: Vec<_> = retained.files.iter().map(|file| (file.path.as_str(), file.status)).collect();
	assert_eq!(
		statuses,
		[("item.txt", FileStatus::Retained), ("next.txt", FileStatus::Unchanged)]
	);
	assert!(!retained.has_changes());

	let pruned = fixture.fetch(defaults.clone().with_prune(true))?;
	assert_eq!(pruned.stats.removed, 1);
	assert_eq!(pruned.files[0].size, 3);
	assert!(pruned.has_changes());
	assert!(!item.exists());
	assert_eq!(fs::read(next.as_std_path())?, b"next");

	fs::remove_file(next.as_std_path())?;
	fixture.set_source(Some(("item.txt", b"tip")))?;
	let retired = fixture.fetch(defaults)?;
	assert_eq!(retired.files.len(), 1);
	assert_eq!(retired.files[0].path.as_str(), "item.txt");
	assert_eq!(retired.stats.added, 1);
	assert_eq!(retired.stats.removed, 0);
	Ok(())
}

type Payload = (&'static str, &'static [u8]);

struct Fixture {
	_server: Option<Server>,
	_temp: TempDir,
	source: SPath,
	destination: SPath,
	repo: Option<SPath>,
	url: Option<String>,
	payload: Arc<Mutex<Option<Payload>>>,
	kind: ResourceKind,
	runtime: Runtime,
}

/// Isolated local, HTTP, and smart HTTP Git sources with a shared destination interface
impl Fixture {
	fn create(kind: ResourceKind) -> Result<Option<Self>> {
		if kind == ResourceKind::GitRepo {
			match Command::new("git").arg("--version").output() {
				Ok(output) if output.status.success() => {}
				Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
				_ => return Err("Should be able to run system Git".into()),
			}
		}
		let (temp, root) = test_support::temp_dir("cross-source")?;
		let source = root.join("source");
		simple_fs::ensure_dir(&source)?;
		let destination = root.join("dest");
		let repo = match kind {
			ResourceKind::GitRepo => {
				let repo = source.join("project.git");
				simple_fs::ensure_dir(&repo)?;
				git_output(&repo, &["init", "--bare", "--template=", "--object-format=sha1"])?;
				git_output(&repo, &["symbolic-ref", "HEAD", "refs/heads/main"])?;
				Some(repo)
			}
			_ => None,
		};
		let payload = Arc::new(Mutex::new(None));
		let server = if kind == ResourceKind::LocalDir {
			None
		} else {
			Some(Server::start(source.clone(), Arc::clone(&payload))?)
		};
		let url = server.as_ref().map(|server| {
			let path = if repo.is_some() {
				"project.git"
			} else {
				"resource?id=fixture-secret"
			};
			format!("{}/{path}", server.origin)
		});
		let runtime = RuntimeBuilder::new_current_thread().enable_all().build()?;
		Ok(Some(Self {
			_server: server,
			_temp: temp,
			source,
			destination,
			repo,
			url,
			payload,
			kind,
			runtime,
		}))
	}

	fn set_source(&self, next: Option<Payload>) -> Result<()> {
		let mut current = self.payload.lock().map_err(|_| "Fixture payload lock poisoned")?;
		if let Some(repo) = &self.repo {
			git_output(repo, &["read-tree", "--empty"])?;
			if let Some((name, bytes)) = next {
				let input = self.source.join("blob");
				fs::write(input.as_std_path(), bytes)?;
				let oid = git_output(repo, &["hash-object", "-w", "--no-filters", "--", input.as_str()])?;
				let entry = format!("100644,{oid},{name}");
				git_output(repo, &["update-index", "--add", "--cacheinfo", &entry])?;
			}
			let tree = git_output(repo, &["write-tree"])?;
			let commit = git_output(
				repo,
				&[
					"-c",
					"user.name=Fixture",
					"-c",
					"user.email=fixture@example.test",
					"commit-tree",
					&tree,
					"-m",
					"fixture",
				],
			)?;
			git_output(repo, &["update-ref", "refs/heads/main", &commit])?;
		} else if self.kind == ResourceKind::LocalDir {
			if let Some((name, _)) = *current {
				fs::remove_file(self.source.join(name).as_std_path())?;
			}
			if let Some((name, bytes)) = next {
				fs::write(self.source.join(name).as_std_path(), bytes)?;
			}
		}
		*current = next;
		Ok(())
	}

	fn fetch(&self, options: FetchOptions) -> grabr::Result<FetchOutcome> {
		self.fetch_with_events(options, None)
	}

	fn fetch_with_events(&self, options: FetchOptions, tx: Option<GrabrTx>) -> grabr::Result<FetchOutcome> {
		if let Some(url) = &self.url {
			self.runtime.block_on(fetch_web(
				FetchWebParams::new(url.as_str(), self.destination.clone()).with_options(options),
				tx,
			))
		} else {
			self.runtime.block_on(fetch_local(
				FetchLocalParams::new(self.source.clone(), self.destination.clone()).with_options(options),
				tx,
			))
		}
	}
}

struct Server {
	origin: String,
	stop: Arc<AtomicBool>,
	worker: Option<JoinHandle<()>>,
}

/// Loopback HTTP fixture serving ordinary responses and the system Git CGI backend
impl Server {
	fn start(root: SPath, payload: Arc<Mutex<Option<Payload>>>) -> Result<Self> {
		let listener = TcpListener::bind(("127.0.0.1", 0))?;
		listener.set_nonblocking(true)?;
		let origin = format!("http://{}", listener.local_addr()?);
		let stop = Arc::new(AtomicBool::new(false));
		let worker_stop = Arc::clone(&stop);
		let worker = thread::spawn(move || {
			while !worker_stop.load(Ordering::Relaxed) {
				match listener.accept() {
					Ok((mut stream, _)) => {
						if let Err(error) = serve(&mut stream, &root, &payload) {
							let _ = respond(&mut stream, "500 Internal Server Error", &[], b"fixture failure");
							eprintln!("Fixture request failed: {error}");
						}
					}
					Err(error) if error.kind() == io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(2)),
					Err(_) => break,
				}
			}
		});
		Ok(Self {
			origin,
			stop,
			worker: Some(worker),
		})
	}
}

/// Stops the fixture before its repository is removed.
impl Drop for Server {
	fn drop(&mut self) {
		self.stop.store(true, Ordering::Relaxed);
		if let Some(worker) = self.worker.take() {
			let _ = worker.join();
		}
	}
}

fn serve(stream: &mut TcpStream, root: &SPath, payload: &Mutex<Option<Payload>>) -> Result<()> {
	stream.set_nonblocking(false)?;
	stream.set_read_timeout(Some(Duration::from_secs(5)))?;
	stream.set_write_timeout(Some(Duration::from_secs(5)))?;
	let mut reader = BufReader::new(&mut *stream);
	let mut line = String::new();
	if reader.read_line(&mut line)? == 0 {
		return Ok(());
	}
	let mut request = line.split_ascii_whitespace();
	let method = request.next().ok_or("Should have a method")?.to_owned();
	let target = request.next().ok_or("Should have a target")?.to_owned();
	let (path, query) = target.split_once('?').unwrap_or((&target, ""));
	let mut size = 0usize;
	let mut content_type = String::new();
	let mut validator = String::new();
	loop {
		line.clear();
		if reader.read_line(&mut line)? == 0 {
			return Err("Incomplete fixture request".into());
		}
		if line == "\r\n" {
			break;
		}
		let (name, value) = line.split_once(':').ok_or("Should have a request header")?;
		match name.to_ascii_lowercase().as_str() {
			"content-length" => size = value.trim().parse()?,
			"content-type" => content_type = value.trim().to_owned(),
			"if-none-match" => validator = value.trim().to_owned(),
			_ => {}
		}
	}
	if size > 64 * 1024 {
		return Err("Fixture request too large".into());
	}
	let mut body = vec![0; size];
	reader.read_exact(&mut body)?;
	if matches!(path, "/project.git/info/refs" | "/project.git/git-upload-pack") {
		let mut child = git_command(root)
			.arg("http-backend")
			.env("GIT_PROJECT_ROOT", root.as_std_path())
			.env("GIT_HTTP_EXPORT_ALL", "1")
			.env("REQUEST_METHOD", method)
			.env("PATH_INFO", path)
			.env("QUERY_STRING", query)
			.env("CONTENT_TYPE", content_type)
			.env("CONTENT_LENGTH", size.to_string())
			.stdin(Stdio::piped())
			.stdout(Stdio::piped())
			.stderr(Stdio::piped())
			.spawn()?;
		child.stdin.take().ok_or("Should have CGI stdin")?.write_all(&body)?;
		let output = child.wait_with_output()?;
		if !output.status.success() {
			return Err("Git CGI fixture failed".into());
		}
		let end = output
			.stdout
			.windows(4)
			.position(|bytes| bytes == b"\r\n\r\n")
			.ok_or("Should have CGI headers")?;
		let headers = std::str::from_utf8(&output.stdout[..end])?;
		let mut status = "200 OK";
		let mut forwarded = Vec::new();
		for line in headers.lines() {
			let (name, value) = line.split_once(':').ok_or("Should have a CGI header")?;
			if name.eq_ignore_ascii_case("status") {
				status = value.trim();
			} else if !name.eq_ignore_ascii_case("content-length") {
				forwarded.push((name, value.trim()));
			}
		}
		return respond(stream, status, &forwarded, &output.stdout[end + 4..]);
	}
	if path == "/project.git" {
		return respond(stream, "200 OK", &[("Content-Type", "text/plain")], b"ordinary HTTP");
	}
	let Some((name, body)) = *payload.lock().map_err(|_| "Fixture payload lock poisoned")? else {
		return respond(stream, "503 Service Unavailable", &[], b"");
	};
	let tag = format!("\"{name}-{}\"", blake3::hash(body).to_hex());
	if validator == tag {
		return respond(stream, "304 Not Modified", &[("ETag", &tag)], b"");
	}
	let disposition = format!("attachment; filename=\"{name}\"");
	respond(
		stream,
		"200 OK",
		&[
			("Content-Type", "text/plain"),
			("Content-Disposition", &disposition),
			("ETag", &tag),
		],
		body,
	)
}

fn respond(stream: &mut TcpStream, status: &str, headers: &[(&str, &str)], body: &[u8]) -> Result<()> {
	write!(stream, "HTTP/1.1 {status}\r\nConnection: close\r\n")?;
	if status != "304 Not Modified" {
		write!(stream, "Content-Length: {}\r\n", body.len())?;
	}
	for (name, value) in headers {
		write!(stream, "{name}: {value}\r\n")?;
	}
	stream.write_all(b"\r\n")?;
	stream.write_all(body)?;
	Ok(())
}

fn git_command(dir: &SPath) -> Command {
	let mut command = Command::new("git");
	command.current_dir(dir.as_std_path()).env_clear();
	for key in ["PATH", "SystemRoot"] {
		if let Some(value) = std::env::var_os(key) {
			command.env(key, value);
		}
	}
	command
		.env("GIT_CONFIG_NOSYSTEM", "1")
		.env("GIT_CONFIG_GLOBAL", dir.join("fixture-git-config").as_std_path())
		.env("GIT_TERMINAL_PROMPT", "0");
	command
}

fn git_output(dir: &SPath, args: &[&str]) -> Result<String> {
	let output = git_command(dir).args(args).output()?;
	if !output.status.success() {
		return Err(format!(
			"Git fixture command failed: {}",
			String::from_utf8_lossy(&output.stderr)
		)
		.into());
	}
	Ok(std::str::from_utf8(&output.stdout)?.trim().to_owned())
}

// endregion: --- Test Support
