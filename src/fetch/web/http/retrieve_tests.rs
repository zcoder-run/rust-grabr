use super::*;

type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

use crate::{FetchWebParams, fetch_web};
use simple_fs::SPath;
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
		None,
	)
	.await?;
	let missing = fetch_web(
		FetchWebParams::new(format!("{base}/docs/missing.html"), missing_dest),
		None,
	)
	.await;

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
	fetch_web(FetchWebParams::new(format!("{base}/docs/"), dest), None).await?;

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
	let dest = SPath::from_std_path(output.path())?;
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
	let first = fetch_web(a.clone(), None).await?;
	let second = fetch_web(b, None).await?;
	let repeated = fetch_web(a, None).await?;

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
