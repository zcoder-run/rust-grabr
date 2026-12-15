use crate::Result;
use std::io::{self, Read};

pub(crate) fn encode_base58(hash: &blake3::Hash) -> String {
	bs58::encode(hash.as_bytes()).into_string()
}

/// Hashes a stream, returning `None` if its length differs from `expected_size`.
pub(crate) fn hash_reader(
	mut reader: impl Read,
	expected_size: u64,
	mut check_progress: impl FnMut() -> Result<()>,
) -> Result<Option<blake3::Hash>> {
	let mut hash = blake3::Hasher::new();
	let mut buffer = [0; 32 * 1024];
	let mut remaining = expected_size;
	loop {
		check_progress()?;
		let count = match reader.read(&mut buffer) {
			Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
			result => result?,
		};
		if count == 0 {
			return Ok((remaining == 0).then(|| hash.finalize()));
		}
		let Some(left) = remaining.checked_sub(count as u64) else {
			return Ok(None);
		};
		remaining = left;
		hash.update(&buffer[..count]);
	}
}

// region:    --- Tests

#[cfg(test)]
mod tests {
	type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

	use super::*;

	#[test]
	fn test_support_hash_hash_reader_expected_length() -> Result<()> {
		// -- Setup & Fixtures
		let input = b"grabr".as_slice();

		// -- Exec & Check
		for (size, expected) in [(0, None), (4, None), (5, Some(blake3::hash(input))), (6, None)] {
			assert_eq!(hash_reader(input, size, || Ok(()))?, expected, "expected size {size}");
		}
		assert_eq!(hash_reader(&[][..], 0, || Ok(()))?, Some(blake3::hash(b"")));
		Ok(())
	}
}

// endregion: --- Tests
