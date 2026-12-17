use super::*;

type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

use crate::{FetchWebParams, fetch_web};
use reqwest::header::HeaderValue;
use simple_fs::SPath;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

#[test]
fn test_fetch_web_http_response_archive_media_types() -> Result<()> {
	// -- Exec & Check
	for (media, expected) in [
		("Application/Zstd; version=1", Some("zst")),
		("application/gzip", Some("gz")),
		("application/x-gzip", Some("gz")),
		("application/zip", Some("zip")),
		("application/x-zip-compressed", Some("zip")),
		("application/octet-stream", None),
		("application/json", None),
		("text/html", None),
	] {
		let mut headers = HeaderMap::new();
		headers.insert(CONTENT_TYPE, HeaderValue::from_str(media)?);
		assert_eq!(archive_extension(&headers), expected, "{media}");
	}
	Ok(())
}

#[test]
fn test_fetch_web_http_response_archive_signatures() {
	// -- Exec & Check
	for (prefix, expected) in [
		(b"\x28\xb5\x2f\xfd".as_slice(), Some("zst")),
		(b"\x1f\x8b\x08".as_slice(), Some("gz")),
		(b"PK\x03\x04".as_slice(), Some("zip")),
		(b"PK\x05\x06".as_slice(), Some("zip")),
		(b"PK\x07\x08".as_slice(), Some("zip")),
		(b"PK\x03".as_slice(), None),
		(b"{\"value\":1}".as_slice(), None),
		(b"".as_slice(), None),
	] {
		assert_eq!(archive_extension_from_prefix(prefix), expected);
	}
}

#[test]
fn test_fetch_web_http_response_filename_precedence() -> Result<()> {
	// -- Setup & Fixtures
	let root = Url::parse("https://example.com/")?;

	// -- Exec & Check
	for (url, disposition, html, extension, expected) in [
		(
			"file.zip",
			Some("attachment; filename*=UTF-8''server; filename=other"),
			false,
			Some("zst"),
			"server",
		),
		(
			"file.zip",
			Some("attachment; filename*=UTF-8''bad%2Fname; filename=plain"),
			false,
			Some("zst"),
			"plain",
		),
		(
			"file.zip",
			Some("attachment; filename=\"bad/name\""),
			false,
			Some("zst"),
			"file.zip",
		),
		("json", None, false, Some("zst"), "json.zst"),
		("report", None, false, Some("gz"), "report.gz"),
		("raw", None, false, None, "raw"),
		("%2F", None, false, Some("zip"), "download.zip"),
		("", None, false, None, "download"),
		("docs", None, true, Some("zip"), "docs.html"),
		("docs/", None, true, None, "index.html"),
	] {
		let path = filename(disposition, &root.join(url)?, html, extension)?;
		assert_eq!(path.as_path().as_str(), expected, "{url}");
	}
	Ok(())
}

#[tokio::test]
async fn test_fetch_web_http_response_archive_download_after_redirect() -> Result<()> {
	// -- Setup & Fixtures
	let listener = TcpListener::bind("127.0.0.1:0").await?;
	let base = format!("http://{}", listener.local_addr()?);
	let output = tempfile::tempdir()?;
	let dest = SPath::from_std_path(output.path())?;
	let zstd = b"\x28\xb5\x2f\xfdexample body";
	let gzip = b"\x1f\x8b\x08example body";
	let zip = b"PK\x03\x04example body";
	let routes = [
		("/start", "302 Found\r\nLocation: /json\r\n", b"".as_slice()),
		(
			"/json",
			"200 OK\r\nContent-Type: application/octet-stream\r\n",
			zstd.as_slice(),
		),
		(
			"/typed",
			"200 OK\r\nContent-Type: application/gzip\r\n",
			gzip.as_slice(),
		),
		("/named", "302 Found\r\nLocation: /kept.bin\r\n", b"".as_slice()),
		(
			"/kept.bin",
			"200 OK\r\nContent-Type: application/zip\r\n",
			zip.as_slice(),
		),
		("/header", "302 Found\r\nLocation: /other.bin\r\n", b"".as_slice()),
		(
			"/other.bin",
			"200 OK\r\nContent-Type: application/zip\r\nContent-Disposition: attachment; filename=server\r\n",
			zip.as_slice(),
		),
	];

	// -- Exec
	let requests = async {
		for (path, name) in [
			("start", "json.zst"),
			("typed", "typed.gz"),
			("named", "kept.bin"),
			("header", "server"),
		] {
			fetch_web(
				FetchWebParams::new(format!("{base}/{path}"), dest.join(path).as_str())
					.with_max_link_depth(0)
					.with_include([name]),
				None,
			)
			.await?;
		}
		Ok::<(), Box<dyn std::error::Error>>(())
	};
	tokio::time::timeout(Duration::from_secs(10), async {
		tokio::try_join!(serve_downloads(listener, &routes), requests)
	})
	.await??;

	// -- Check
	for (path, name, expected) in [
		("start", "json.zst", zstd.as_slice()),
		("typed", "typed.gz", gzip.as_slice()),
		("named", "kept.bin", zip.as_slice()),
		("header", "server", zip.as_slice()),
	] {
		assert_eq!(std::fs::read(dest.join(path).join(name).as_std_path())?, expected);
	}
	Ok(())
}

// -- Test Support

async fn serve_downloads(listener: TcpListener, routes: &[(&str, &str, &[u8])]) -> Result<()> {
	for &(path, status_and_headers, body) in routes {
		let (mut stream, _) = listener.accept().await?;
		let mut lines = BufReader::new(&mut stream).lines();
		let line = lines.next_line().await?.ok_or("Should have a request line")?;
		assert_eq!(line.split_ascii_whitespace().nth(1), Some(path));
		while let Some(line) = lines.next_line().await? {
			if line.is_empty() {
				break;
			}
		}
		let headers = format!(
			"HTTP/1.1 {status_and_headers}Content-Length: {}\r\nConnection: close\r\n\r\n",
			body.len()
		);
		stream.write_all(headers.as_bytes()).await?;
		stream.write_all(body).await?;
	}
	Ok(())
}
