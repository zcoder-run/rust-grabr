#![doc = include_str!("../../../../docs/rustdoc/fetch/web/git/command.md")]

use crate::{Error, Result};
use simple_fs::SPath;
use std::env;
use std::fs::File;
use std::io::{self, Read, Seek};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};
use tempfile::{TempDir, tempfile};

const COMMAND_TIMEOUT: Duration = Duration::from_secs(90);
const POLL_INTERVAL: Duration = Duration::from_millis(10);
const METADATA_LIMIT: u64 = 16 * 1024 * 1024;

/// Disposable object database, isolated from the caller's Git configuration.
pub(crate) struct GitWorkspace {
	_temp: TempDir,
	path: SPath,
	deadline: Option<Instant>,
}

/// Constructors
impl GitWorkspace {
	pub(crate) fn temporary(deadline: Option<Instant>) -> Result<Self> {
		let temp = tempfile::tempdir()?;
		let path = SPath::from_std_path(temp.path())
			.map_err(|_| Error::InvalidConfiguration("Git temporary path is not valid UTF-8".into()))?;
		Ok(Self {
			_temp: temp,
			path,
			deadline,
		})
	}
}

/// Git operations
impl GitWorkspace {
	pub(crate) fn initialize(&self, oid_len: usize) -> Result<()> {
		let object_format = match oid_len {
			40 => "--object-format=sha1",
			64 => "--object-format=sha256",
			_ => return Err(Error::GitRetrievalFailed),
		};
		self.output(&["init", "--bare", "--template=", object_format])?;
		Ok(())
	}

	pub(crate) fn fetch_commit(&self, repository: &str, object: &str) -> Result<Option<String>> {
		let fetched = self.run(&[
			"fetch",
			"--no-tags",
			"--no-write-fetch-head",
			"--depth=1",
			"--",
			repository,
			object,
		])?;
		if !fetched.success {
			if fetched
				.stderr
				.windows(b"not our ref".len())
				.any(|bytes| bytes == b"not our ref")
				|| fetched
					.stderr
					.windows(b"couldn't find remote ref".len())
					.any(|bytes| bytes == b"couldn't find remote ref")
				|| fetched
					.stderr
					.windows(b"unadvertised object".len())
					.any(|bytes| bytes == b"unadvertised object")
			{
				return Ok(None);
			}
			return Err(Error::GitRetrievalFailed);
		}

		let expression = format!("{object}^{{commit}}");
		let peeled = self.run(&["rev-parse", "--verify", "--end-of-options", &expression])?;
		if !peeled.success {
			return Err(Error::GitResourceKindMismatch);
		}
		let commit = std::str::from_utf8(&peeled.stdout).map_err(|_| Error::GitRetrievalFailed)?;
		Ok(Some(commit.trim_end_matches(['\n', '\r']).to_owned()))
	}

	pub(crate) fn output(&self, args: &[&str]) -> Result<Vec<u8>> {
		let output = self.run(args)?;
		if output.success {
			Ok(output.stdout)
		} else {
			Err(Error::GitRetrievalFailed)
		}
	}

	pub(crate) fn blob(&self, oid: &str, size: u64) -> Result<File> {
		let mut stdout = tempfile()?;
		let stderr = tempfile()?;
		if !self.run_to_files(&["cat-file", "blob", oid], &stdout, &stderr)? || stdout.metadata()?.len() != size {
			return Err(Error::GitRetrievalFailed);
		}
		stdout.rewind()?;
		Ok(stdout)
	}
}

// region:    --- Support

struct GitOutput {
	success: bool,
	stdout: Vec<u8>,
	stderr: Vec<u8>,
}

/// Isolated subprocess execution
impl GitWorkspace {
	fn run(&self, args: &[&str]) -> Result<GitOutput> {
		let stdout = tempfile()?;
		let stderr = tempfile()?;
		let success = self.run_to_files(args, &stdout, &stderr)?;
		Ok(GitOutput {
			success,
			stdout: read_metadata(stdout)?,
			stderr: read_metadata(stderr)?,
		})
	}

	fn run_to_files(&self, args: &[&str], stdout: &File, stderr: &File) -> Result<bool> {
		let now = Instant::now();
		if self.deadline.is_some_and(|deadline| deadline <= now) {
			return Err(Error::Timeout);
		}
		let stop = self
			.deadline
			.map_or(now + COMMAND_TIMEOUT, |deadline| deadline.min(now + COMMAND_TIMEOUT));

		let mut command = Command::new("git");
		command.env_clear();
		for key in ["PATH", "SystemRoot"] {
			if let Some(value) = env::var_os(key) {
				command.env(key, value);
			}
		}
		let global_config = self.path.join("grabr-global-config");
		let ceiling = self.path.parent().ok_or(Error::GitRetrievalFailed)?;
		let mut child = command
			.current_dir(self.path.as_std_path())
			.env("LC_ALL", "C")
			.env("GIT_CONFIG_NOSYSTEM", "1")
			.env("GIT_CONFIG_GLOBAL", global_config.as_std_path())
			.env("GIT_CEILING_DIRECTORIES", ceiling.as_std_path())
			.env("GIT_TERMINAL_PROMPT", "0")
			.env("GIT_ALLOW_PROTOCOL", "http:https")
			.args([
				"--no-pager",
				"-c",
				"http.followRedirects=false",
				"-c",
				"http.lowSpeedLimit=1",
				"-c",
				"http.lowSpeedTime=15",
				"-c",
				"fetch.recurseSubmodules=false",
				"-c",
				"fetch.fsckObjects=true",
				"-c",
				"maintenance.auto=false",
				"-c",
				"gc.auto=0",
			])
			.args(args)
			.stdin(Stdio::null())
			.stdout(Stdio::from(stdout.try_clone()?))
			.stderr(Stdio::from(stderr.try_clone()?))
			.spawn()
			.map_err(|error| match error.kind() {
				io::ErrorKind::NotFound => Error::GitExecutableUnavailable,
				_ => Error::GitRetrievalFailed,
			})?;

		let success = loop {
			let now = Instant::now();
			let status = child.try_wait();
			if let Ok(Some(status)) = status
				&& now < stop
			{
				break status.success();
			}
			if now >= stop || status.is_err() {
				let _ = child.kill();
				let _ = child.wait();
				return Err(if now < stop {
					Error::GitRetrievalFailed
				} else if self.deadline.is_some_and(|deadline| now >= deadline) {
					Error::Timeout
				} else {
					Error::GitCommandTimedOut
				});
			}
			thread::sleep(POLL_INTERVAL.min(stop.saturating_duration_since(now)));
		};

		Ok(success)
	}
}

fn read_metadata(mut file: File) -> Result<Vec<u8>> {
	file.rewind()?;
	let mut bytes = Vec::new();
	file.take(METADATA_LIMIT + 1).read_to_end(&mut bytes)?;
	if bytes.len() as u64 > METADATA_LIMIT {
		return Err(Error::GitRetrievalFailed);
	}
	Ok(bytes)
}

// endregion: --- Support
