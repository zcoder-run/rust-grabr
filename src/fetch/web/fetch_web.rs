use super::git as git_adapter;
use super::git::{GitBlob, ResolvedGit};
use super::http::{self, HttpBody, HttpInput};
use crate::engine::Destination;
use crate::engine::{Content, Operation};
use crate::engine::{FetchTarget, execute};
use crate::{Error, FetchOutcome, FetchWebParams, GrabrTx, ResourceKind, Result, WebStrategy};
use simple_fs::SPath;
use std::io::Read;
use tokio::runtime::Handle;
use url::Url;

/// Fetches and synchronizes an HTTP(S) resource or Git selection without transforming its bytes.
///
/// HTTP walks in-scope links from HTML by default. Set the link depth to zero for single-resource retrieval.
///
/// Run this future on Tokio with I/O and time enabled. Git retrieval requires `git`
/// on `PATH`; use [`WebStrategy::Http`] to download a Git provider's web page instead.
#[doc = include_str!("../../../docs/rustdoc/fetch/web/entry/fetch_web.md")]
pub async fn fetch_web(params: FetchWebParams, tx: impl Into<Option<GrabrTx>>) -> Result<FetchOutcome> {
	let FetchWebParams {
		url,
		dest_dir,
		options,
		strategy,
		max_link_depth,
		throttle_ms,
	} = params;
	let runtime = Handle::current();
	execute(
		options,
		tx.into(),
		move |operation| prepare(operation, &url, &dest_dir, strategy, throttle_ms),
		move |operation, target, input| match input {
			WebInput::Http(input) => http::discover(operation, target, input, &runtime, max_link_depth)
				.map(|discovery| discovery.map(Body::Http)),
			WebInput::Git(input) => Ok(git_adapter::discover(operation, input)?.map(Body::Git)),
		},
		open,
	)
	.await
}

// region:    --- Support

enum WebInput {
	Http(HttpInput),
	Git(ResolvedGit),
}

enum Body {
	Http(HttpBody),
	Git(GitBlob),
}

fn prepare(
	operation: &Operation,
	raw: &str,
	dest_dir: &SPath,
	strategy: WebStrategy,
	throttle_ms: Option<i32>,
) -> Result<(FetchTarget, WebInput)> {
	let invalid = || Error::InvalidConfiguration("expected an HTTP(S) source URL with a host".into());
	let url = Url::parse(raw).map_err(|_| invalid())?;
	if !http::is_web_url(&url) {
		return Err(invalid());
	}
	if let Some(location) = git_adapter::detect(&url, strategy)? {
		let git = git_adapter::resolve(location, operation.deadline())?;
		let target = git_adapter::target(operation, dest_dir, &git)?;
		return Ok((target, WebInput::Git(git)));
	}

	let (input, binding, source) = http::prepare(url, throttle_ms)?;
	let destination = Destination::acquire(dest_dir, &operation.options, None)?;
	let target = FetchTarget {
		destination,
		binding,
		source,
		kind: ResourceKind::WebFile,
	};
	Ok((target, WebInput::Http(input)))
}

fn open(body: Body) -> Result<Content<Box<dyn Read>>> {
	match body {
		Body::Http(body) => http::open(body),
		Body::Git(blob) => Ok(Content::Read {
			reader: Box::new(blob.open()?),
			transferred: true,
		}),
	}
}

// endregion: --- Support
