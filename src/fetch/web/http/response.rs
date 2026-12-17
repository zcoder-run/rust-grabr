use crate::Result;
use crate::engine::{ContentPath, validate_target_names};
use percent_encoding::percent_decode_str;
use reqwest::header::{AsHeaderName, CONTENT_TYPE, HeaderMap};
use url::Url;

/// Ignores ambiguous or non-textual metadata.
pub(crate) fn single_header(headers: &HeaderMap, name: impl AsHeaderName) -> Option<&str> {
	let all = headers.get_all(name);
	let mut values = all.iter();
	let value = values.next()?.to_str().ok()?;
	values.next().is_none().then_some(value)
}

/// Returns `None` only when a bounded inspection of the payload is appropriate.
pub(crate) fn media_is_html(headers: &HeaderMap) -> Option<bool> {
	if !headers.contains_key(CONTENT_TYPE) {
		return None;
	}
	let Some(media) = media_type(headers) else {
		return Some(false);
	};
	if media.eq_ignore_ascii_case("text/html") || media.eq_ignore_ascii_case("application/xhtml+xml") {
		Some(true)
	} else if media.is_empty()
		|| [
			"application/octet-stream",
			"binary/octet-stream",
			"application/unknown",
			"unknown/unknown",
		]
		.iter()
		.any(|generic| media.eq_ignore_ascii_case(generic))
	{
		None
	} else {
		Some(false)
	}
}

pub(crate) fn prefix_is_html(prefix: &[u8]) -> bool {
	let text = String::from_utf8_lossy(prefix);
	let text = text.strip_prefix('\u{feff}').unwrap_or(&text).trim_ascii_start();
	if starts_markup(text, "<html") {
		return true;
	}
	if text.get(..9).is_some_and(|value| value.eq_ignore_ascii_case("<!doctype"))
		&& let Some(rest) = text.get(9..)
		&& rest.as_bytes().first().is_some_and(u8::is_ascii_whitespace)
		&& starts_markup(rest.trim_ascii_start(), "html")
	{
		return true;
	}
	starts_markup(text, "<head")
		&& htmlr::select(text, ["head > title"]).is_ok_and(|titles| {
			titles
				.iter()
				.any(|title| title.text.as_deref().is_some_and(|text| !text.trim().is_empty()))
		})
}

pub(super) fn archive_extension(headers: &HeaderMap) -> Option<&'static str> {
	let media = media_type(headers)?;
	[
		("application/zstd", "zst"),
		("application/x-zstd", "zst"),
		("application/gzip", "gz"),
		("application/x-gzip", "gz"),
		("application/zip", "zip"),
		("application/x-zip", "zip"),
		("application/x-zip-compressed", "zip"),
	]
	.into_iter()
	.find_map(|(kind, extension)| media.eq_ignore_ascii_case(kind).then_some(extension))
}

pub(super) fn archive_extension_from_prefix(prefix: &[u8]) -> Option<&'static str> {
	if prefix.starts_with(b"\x28\xb5\x2f\xfd") {
		Some("zst")
	} else if prefix.starts_with(b"\x1f\x8b\x08") {
		Some("gz")
	} else if [b"PK\x03\x04", b"PK\x05\x06", b"PK\x07\x08"]
		.iter()
		.any(|signature| prefix.starts_with(*signature))
	{
		Some("zip")
	} else {
		None
	}
}

pub(crate) fn filename(
	disposition: Option<&str>,
	url: &Url,
	html: bool,
	inferred_extension: Option<&str>,
) -> Result<ContentPath> {
	if let Some((plain, extended)) = disposition.and_then(disposition_names)
		&& let Some(path) = extended
			.as_deref()
			.and_then(safe_name)
			.or_else(|| plain.as_deref().and_then(safe_name))
	{
		return Ok(path);
	}

	let raw = url.path();
	let url_name = if html && raw.ends_with('/') {
		None
	} else {
		raw.trim_end_matches('/')
			.rsplit_once('/')
			.and_then(|(_, segment)| decode_utf8(segment))
			.as_deref()
			.and_then(safe_name)
	};
	if html {
		return match url_name {
			Some(path) if path.as_path().extension().is_none() => {
				ContentPath::from_filename(&format!("{}.html", path.as_path().as_str()))
			}
			Some(path) => Ok(path),
			None => ContentPath::from_filename("index.html"),
		};
	}

	if let Some(extension) = inferred_extension
		&& url_name.as_ref().is_none_or(|path| path.as_path().extension().is_none())
	{
		let base = url_name.as_ref().map_or("download", |path| path.as_path().as_str());
		if let Some(path) =
			safe_name(&format!("{base}.{extension}")).or_else(|| safe_name(&format!("download.{extension}")))
		{
			return Ok(path);
		}
	}
	url_name.map_or_else(|| ContentPath::from_filename("download"), Ok)
}

// region:    --- Support

fn media_type(headers: &HeaderMap) -> Option<&str> {
	let value = single_header(headers, CONTENT_TYPE)?;
	Some(value.split_once(';').map_or(value, |(media, _)| media).trim())
}

fn starts_markup(text: &str, start: &str) -> bool {
	text.get(..start.len()).is_some_and(|prefix| prefix.eq_ignore_ascii_case(start))
		&& text
			.as_bytes()
			.get(start.len())
			.is_some_and(|byte| *byte == b'>' || byte.is_ascii_whitespace())
}

fn safe_name(raw: &str) -> Option<ContentPath> {
	let path = ContentPath::from_filename(raw).ok()?;
	validate_target_names([&path]).ok()?;
	Some(path)
}

pub(super) fn decode_utf8(raw: &str) -> Option<String> {
	for (index, _) in raw.match_indices('%') {
		let digits = raw.as_bytes().get(index + 1..index + 3)?;
		if !digits.iter().all(u8::is_ascii_hexdigit) {
			return None;
		}
	}
	Some(percent_decode_str(raw).decode_utf8().ok()?.into_owned())
}

fn disposition_names(raw: &str) -> Option<(Option<String>, Option<String>)> {
	let (kind, mut rest) = raw.split_once(';')?;
	if !is_token(kind.trim()) {
		return None;
	}

	let (mut plain, mut extended) = (None, None);
	let mut seen_extended = false;
	loop {
		let (key, value) = rest.split_once('=')?;
		let key = key.trim();
		if !is_token(key) {
			return None;
		}
		let (value, quoted, tail) = parameter_value(value.trim_ascii_start())?;
		if key.eq_ignore_ascii_case("filename") {
			if plain.replace(value).is_some() {
				return None;
			}
		} else if key.eq_ignore_ascii_case("filename*") {
			if seen_extended {
				return None;
			}
			seen_extended = true;
			if !quoted
				&& let Some((charset, value)) = value.split_once('\'')
				&& charset.eq_ignore_ascii_case("utf-8")
				&& let Some((_, encoded)) = value.split_once('\'')
			{
				extended = decode_utf8(encoded);
			}
		}
		if tail.is_empty() {
			return Some((plain, extended));
		}
		rest = tail.strip_prefix(';')?;
	}
}

fn parameter_value(raw: &str) -> Option<(String, bool, &str)> {
	if let Some(quoted) = raw.strip_prefix('"') {
		let mut value = String::new();
		let mut escaped = false;
		for (index, ch) in quoted.char_indices() {
			if escaped {
				// Do not unescape separators into seemingly safe names.
				if !matches!(ch, '"' | '\\') {
					value.push('\\');
				}
				value.push(ch);
				escaped = false;
			} else if ch == '\\' {
				escaped = true;
			} else if ch == '"' {
				return Some((value, true, quoted[index + 1..].trim_ascii_start()));
			} else {
				value.push(ch);
			}
		}
		None
	} else {
		let end = raw.find(';').unwrap_or(raw.len());
		let value = raw[..end].trim_ascii_end();
		is_token(value).then(|| (value.to_owned(), false, &raw[end..]))
	}
}

fn is_token(value: &str) -> bool {
	!value.is_empty()
		&& value
			.bytes()
			.all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
}

// endregion: --- Support

// region:    --- Tests

#[cfg(test)]
#[path = "response_tests.rs"]
mod tests;

// endregion: --- Tests
