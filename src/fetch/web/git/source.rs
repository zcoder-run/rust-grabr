#![doc = include_str!("../../../../docs/rustdoc/fetch/web/git/source.md")]

use super::command::GitWorkspace;
use crate::engine::{ContentPath, GitSelection, RetrievalMetadata, SourceBinding};
use crate::{Error, ResourceKind, Result, WebStrategy};
use percent_encoding::percent_decode_str;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;
use url::Url;

/// A repository locator and the still-unresolved revision/path portion of a provider URL.
pub(crate) struct GitLocation {
	repository: Url,
	request: GitRequest,
}

/// Validated selection and the disposable repository that contains its pinned commit.
pub(crate) struct ResolvedGit {
	pub(crate) workspace: Arc<GitWorkspace>,
	pub(crate) repository: Url,
	pub(crate) root: Option<ContentPath>,
	pub(crate) kind: ResourceKind,
	pub(crate) binding: SourceBinding,
	pub(crate) retrieval: RetrievalMetadata,
}

/// Chooses a Git locator without falling back from a recognized Git request after an error.
pub(crate) fn detect(url: &Url, strategy: WebStrategy) -> Result<Option<GitLocation>> {
	if strategy == WebStrategy::Http {
		return Ok(None);
	}

	let raw_path = url.path().trim_matches('/');
	let segments: Vec<_> = raw_path.split('/').collect();
	let provider = match url.host_str() {
		Some("github.com" | "www.github.com") => Some("github.com"),
		Some("gitlab.com" | "www.gitlab.com") => Some("gitlab.com"),
		_ => None,
	};
	let shape = match provider {
		Some("github.com") => github_shape(&segments),
		Some("gitlab.com") => gitlab_shape(&segments),
		_ => None,
	};
	if shape.is_none() && (provider.is_some() || (strategy == WebStrategy::Auto && !raw_path.ends_with(".git"))) {
		return if strategy == WebStrategy::Git {
			Err(Error::InvalidConfiguration("unsupported Git repository URL".into()))
		} else {
			Ok(None)
		};
	}
	if !url.username().is_empty() || url.password().is_some() || url.query().is_some() {
		return Err(Error::InvalidConfiguration(
			"Git repository URLs do not support user information or query parameters".into(),
		));
	}

	let mut repository = url.clone();
	repository.set_fragment(None);
	let request = if let Some((project, request)) = shape {
		let mut project = project.iter().map(|segment| decode(segment)).collect::<Result<Vec<_>>>()?;
		let name = project.last_mut().ok_or(Error::GitRetrievalFailed)?;
		if !name.ends_with(".git") {
			name.push_str(".git");
		}
		repository.set_host(provider).map_err(|_| Error::GitRetrievalFailed)?;
		repository
			.path_segments_mut()
			.map_err(|_| Error::GitRetrievalFailed)?
			.clear()
			.extend(&project);
		match request {
			Some((kind, tail)) => GitRequest::Path {
				kind,
				segments: tail.iter().map(|segment| decode(segment)).collect::<Result<_>>()?,
			},
			None => GitRequest::Default,
		}
	} else {
		if !raw_path.is_empty() && url.path().ends_with('/') {
			repository.set_path(url.path().trim_end_matches('/'));
		}
		GitRequest::Default
	};
	Ok(Some(GitLocation { repository, request }))
}

/// Uses Git protocol advertisements and verifies candidate paths in immutable commits.
pub(crate) fn resolve(location: GitLocation, deadline: Option<Instant>) -> Result<ResolvedGit> {
	let workspace = GitWorkspace::temporary(deadline)?;
	let remote = location.repository.as_str();
	let listing = workspace.output(&["ls-remote", "--symref", "--", remote, "HEAD", "refs/heads/*", "refs/tags/*"])?;
	let advertisement = Advertisement::parse(&listing)?;
	let candidates = advertisement.candidates(&location.request)?;
	let oid_len = advertisement
		.oid_len
		.or_else(|| candidates.first().map(|candidate| candidate.object.len()))
		.ok_or(Error::GitRevisionUnavailable)?;
	workspace.initialize(oid_len)?;
	let mut commits = BTreeMap::new();
	let resolved = resolve_candidates(&location.request, &candidates, |candidate| {
		if let std::collections::btree_map::Entry::Vacant(entry) = commits.entry(candidate.object) {
			let commit = workspace.fetch_commit(remote, candidate.object)?;
			entry.insert(commit);
		}
		let Some(commit) = commits.get(candidate.object).and_then(Option::as_deref) else {
			return if candidate.advertised {
				Err(Error::GitRetrievalFailed)
			} else {
				Ok(Probe::MissingRevision)
			};
		};
		if commit != candidate.commit {
			return if candidate.advertised {
				Err(Error::GitRetrievalFailed)
			} else {
				Ok(Probe::MissingRevision)
			};
		}
		if let Some(root) = &candidate.root {
			path_kind(&workspace, commit, root)
		} else {
			Ok(Probe::Tree)
		}
	})?;

	let kind = match location.request {
		GitRequest::Default => ResourceKind::GitRepo,
		GitRequest::Path {
			kind: PathKind::Tree, ..
		} => ResourceKind::GitTree,
		GitRequest::Path {
			kind: PathKind::File, ..
		} => ResourceKind::GitFile,
	};
	let selection = match (&resolved.root, kind) {
		(Some(root), ResourceKind::GitFile) => GitSelection::File(root.as_path().as_str()),
		(Some(root), _) => GitSelection::Tree(root.as_path().as_str()),
		(None, _) => GitSelection::Repository,
	};
	let binding = SourceBinding::git(remote, selection)?;
	let retrieval = RetrievalMetadata::git(resolved.selector.as_deref(), resolved.commit)?;
	Ok(ResolvedGit {
		workspace: Arc::new(workspace),
		repository: location.repository,
		root: resolved.root.clone(),
		kind,
		binding,
		retrieval,
	})
}

// region:    --- Support

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PathKind {
	Tree,
	File,
}

enum GitRequest {
	Default,
	Path { kind: PathKind, segments: Vec<String> },
}

type ProviderShape<'a> = (&'a [&'a str], Option<(PathKind, &'a [&'a str])>);

#[derive(Default)]
struct Advertisement<'a> {
	head: Option<&'a str>,
	default_ref: Option<&'a str>,
	refs: BTreeMap<&'a str, &'a str>,
	oid_len: Option<usize>,
}

struct Candidate<'a> {
	selector: Option<String>,
	root: Option<ContentPath>,
	object: &'a str,
	commit: &'a str,
	advertised: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Probe {
	MissingRevision,
	MissingPath,
	Tree,
	File,
	Unsupported,
}

fn github_shape<'a>(segments: &'a [&'a str]) -> Option<ProviderShape<'a>> {
	let [owner, project, tail @ ..] = segments else {
		return None;
	};
	let owner = decode(owner).ok()?.to_ascii_lowercase();
	if matches!(
		owner.as_str(),
		"apps"
			| "collections"
			| "contact"
			| "enterprise"
			| "events"
			| "explore"
			| "features"
			| "issues"
			| "login"
			| "marketplace"
			| "new"
			| "notifications"
			| "orgs"
			| "pricing"
			| "pulls"
			| "search"
			| "settings"
			| "site"
			| "sponsors"
			| "topics"
			| "trending"
			| "users"
	) || !project_segment(&owner)
		|| !decode(project).is_ok_and(|name| project_segment(&name))
	{
		return None;
	}
	let request = match tail {
		[] => None,
		["tree", rest @ ..] if !rest.is_empty() => Some((PathKind::Tree, rest)),
		["blob", rest @ ..] if !rest.is_empty() => Some((PathKind::File, rest)),
		_ => return None,
	};
	Some((&segments[..2], request))
}

fn gitlab_shape<'a>(segments: &'a [&'a str]) -> Option<ProviderShape<'a>> {
	let marker = segments.iter().position(|segment| *segment == "-");
	let (project, request) = match marker {
		Some(index) => {
			let request = match &segments[index + 1..] {
				["tree", rest @ ..] if !rest.is_empty() => (PathKind::Tree, rest),
				["blob", rest @ ..] if !rest.is_empty() => (PathKind::File, rest),
				_ => return None,
			};
			(&segments[..index], Some(request))
		}
		None => (segments, None),
	};
	if project.len() < 2
		|| !project
			.iter()
			.all(|segment| decode(segment).is_ok_and(|name| project_segment(&name)))
	{
		return None;
	}
	let first = decode(project[0]).ok()?.to_ascii_lowercase();
	if matches!(
		first.as_str(),
		"admin"
			| "api"
			| "dashboard"
			| "explore"
			| "groups"
			| "help"
			| "oauth"
			| "projects"
			| "public"
			| "search"
			| "users"
	) {
		return None;
	}
	Some((project, request))
}

fn project_segment(name: &str) -> bool {
	!matches!(name, "" | "." | ".." | "-" | ".git")
		&& name
			.bytes()
			.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

fn decode(value: &str) -> Result<String> {
	percent_decode_str(value)
		.decode_utf8()
		.map(|value| value.into_owned())
		.map_err(|_| Error::InvalidConfiguration("Git URL contains invalid UTF-8".into()))
}

/// Advertisement parsing and candidate generation
impl<'a> Advertisement<'a> {
	fn parse(bytes: &'a [u8]) -> Result<Self> {
		let mut parsed = Self::default();
		let listing = std::str::from_utf8(bytes).map_err(|_| Error::GitRetrievalFailed)?;
		for line in listing.lines() {
			let (value, name) = line.split_once('\t').ok_or(Error::GitRetrievalFailed)?;
			if let Some(reference) = value.strip_prefix("ref: ") {
				if name != "HEAD"
					|| !reference.starts_with("refs/heads/")
					|| parsed.default_ref.replace(reference).is_some()
				{
					return Err(Error::GitRetrievalFailed);
				}
				continue;
			}
			if !is_oid(value) || parsed.oid_len.replace(value.len()).is_some_and(|len| len != value.len()) {
				return Err(Error::GitRetrievalFailed);
			}
			if name == "HEAD" {
				if parsed.head.replace(value).is_some() {
					return Err(Error::GitRetrievalFailed);
				}
			} else if !(name.starts_with("refs/heads/") || name.starts_with("refs/tags/"))
				|| parsed.refs.insert(name, value).is_some()
			{
				return Err(Error::GitRetrievalFailed);
			}
		}
		Ok(parsed)
	}

	fn candidates<'b>(&self, request: &'b GitRequest) -> Result<Vec<Candidate<'b>>>
	where
		'a: 'b,
	{
		let GitRequest::Path { kind, segments } = request else {
			let head = self.head.ok_or(Error::GitRevisionUnavailable)?;
			if self.default_ref.and_then(|name| self.refs.get(name).copied()) != Some(head) {
				return Err(Error::GitRevisionUnavailable);
			}
			return Ok(vec![Candidate {
				selector: None,
				root: None,
				object: head,
				commit: head,
				advertised: true,
			}]);
		};

		let mut candidates = Vec::new();
		let mut invalid_path = false;
		for end in 1..=segments.len() {
			if end == segments.len() && *kind == PathKind::File {
				break;
			}
			let selector = segments[..end].join("/");
			let branch = format!("refs/heads/{selector}");
			let tag = format!("refs/tags/{selector}");
			let peeled = format!("{tag}^{{}}");
			let branch = self.refs.get(branch.as_str()).copied();
			let tag = self.refs.get(tag.as_str()).copied();
			let peeled = self.refs.get(peeled.as_str()).copied();
			let direct = end == 1 && is_oid(&segments[0]) && self.oid_len.is_none_or(|len| len == segments[0].len());
			if branch.is_none() && tag.is_none() && !direct {
				continue;
			}

			let tail = &segments[end..];
			let root = if tail.is_empty() {
				None
			} else if tail
				.iter()
				.any(|segment| segment.contains('/') || segment.eq_ignore_ascii_case(".git"))
			{
				invalid_path = true;
				continue;
			} else {
				match ContentPath::from_slash_path(&tail.join("/")) {
					Ok(root) => Some(root),
					Err(_) => {
						invalid_path = true;
						continue;
					}
				}
			};

			for (object, commit) in branch
				.map(|oid| (oid, oid))
				.into_iter()
				.chain(tag.map(|oid| (oid, peeled.unwrap_or(oid))))
			{
				candidates.push(Candidate {
					selector: Some(selector.clone()),
					root: root.clone(),
					object,
					commit,
					advertised: true,
				});
			}
			if direct {
				// Borrow the original segment, not the joined selector. An object ID never contains a slash.
				let oid = segments[0].as_str();
				candidates.push(Candidate {
					selector: Some(selector),
					root,
					object: oid,
					commit: oid,
					advertised: false,
				});
			}
		}
		if candidates.is_empty() && invalid_path {
			return Err(Error::InvalidConfiguration("invalid Git content root".into()));
		}
		Ok(candidates)
	}
}

fn resolve_candidates<'a, 'b>(
	request: &GitRequest,
	candidates: &'a [Candidate<'b>],
	mut probe: impl FnMut(&Candidate<'b>) -> Result<Probe>,
) -> Result<&'a Candidate<'b>> {
	let mut resolved: Option<&Candidate<'_>> = None;
	let mut missing_path = false;
	let mut wrong_kind = false;
	for candidate in candidates {
		let observed = probe(candidate)?;
		let expected = match request {
			GitRequest::Default
			| GitRequest::Path {
				kind: PathKind::Tree, ..
			} => Probe::Tree,
			GitRequest::Path {
				kind: PathKind::File, ..
			} => Probe::File,
		};
		if observed == expected {
			if let Some(previous) = resolved {
				if previous.selector != candidate.selector
					|| previous.root != candidate.root
					|| previous.commit != candidate.commit
				{
					return Err(Error::AmbiguousGitReference);
				}
			} else {
				resolved = Some(candidate);
			}
		} else {
			missing_path |= observed == Probe::MissingPath;
			wrong_kind |= !matches!(observed, Probe::MissingRevision | Probe::MissingPath);
		}
	}
	resolved.ok_or(if wrong_kind {
		Error::GitResourceKindMismatch
	} else if missing_path {
		Error::GitPathUnavailable
	} else {
		Error::GitRevisionUnavailable
	})
}

fn path_kind(workspace: &GitWorkspace, commit: &str, root: &ContentPath) -> Result<Probe> {
	let path = root.as_path().as_str();
	let entries = workspace.output(&["--literal-pathspecs", "ls-tree", "-z", "--full-tree", commit, "--", path])?;
	if entries.is_empty() {
		return Ok(Probe::MissingPath);
	}
	let entry = entries.strip_suffix(b"\0").ok_or(Error::GitRetrievalFailed)?;
	let entry = std::str::from_utf8(entry).map_err(|_| Error::GitRetrievalFailed)?;
	let (metadata, name) = entry.split_once('\t').ok_or(Error::GitRetrievalFailed)?;
	if name != path {
		return Err(Error::GitRetrievalFailed);
	}
	Ok(match metadata.split_once(' ').map(|(mode, _)| mode) {
		Some("040000") => Probe::Tree,
		Some("100644" | "100755") => Probe::File,
		_ => Probe::Unsupported,
	})
}

pub(crate) fn is_oid(value: &str) -> bool {
	matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

// endregion: --- Support

// region:    --- Tests

#[cfg(test)]
#[path = "source-tests.rs"]
mod tests;

// endregion: --- Tests
